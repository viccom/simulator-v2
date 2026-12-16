//! The PPI slave dialogue: one request in, `E5` then a polled reply out.
//!
//! PPI is unbalanced in the master's favour and a slave may not grab the bus
//! whenever it has an answer, so one exchange is three wire steps:
//!
//! 1. the master sends an `SD2` request (control `0x6C`);
//! 2. the slave answers with the single character `E5` — an immediate "I have
//!    it", before the reply is even assembled;
//! 3. the master sends an `SD1` poll (`0x5C`); the slave replies with an `SD2`
//!    (control `0x08`) carrying the answer. If the master polls twice because it
//!    missed the first reply, its second poll carries `0x7C` (FCB set) and the
//!    slave must answer the *same* buffered PDU again.
//!
//! So the session holds exactly one buffered reply, and it stays valid across a
//! repeat poll. That repeat-poll rule is the whole reason `handle` returns an
//! optional frame rather than writing to the port itself.
//!
//! This layer decides *link* questions (is this frame for me, which control byte
//! do I answer with, what happens to a poll with nothing buffered). Service
//! semantics live in [`super::pdu`]; memory in [`super::store`].

use super::pdu::{self, Job, PduError, Request};
use super::ppi::{self, Frame, SD1, SD2};
use super::store::Store;

use super::config::PpiArea;

/// Highest PDU length this slave will advertise. An SD2 carries at most
/// [`MAX_SD2_PAYLOAD`] bytes of payload and an S7 job response needs 18 bytes of
/// framing on top, so 240 is both the largest honest number and what a real
/// S7-200 answers with.
pub const MAX_PDU: u16 = 240;
/// PDU length before any `SetupCommunication` has been seen.
pub const DEFAULT_PDU: u16 = 240;

/// What the slave should put on the wire next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// Send the single-character acknowledge, nothing else.
    Ack,
    /// Send this whole frame.
    Frame(Vec<u8>),
    /// Send nothing: the frame was for another station, or was a poll with no
    /// answer buffered. Staying silent is protocol-correct here — the master's
    /// own timeout is what ends that dialogue.
    Silent,
}

/// One outcome, for tests and the worker's log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handled {
    /// A service ran and a reply is buffered.
    Served,
    /// A reply was re-sent to a repeat poll.
    Repoll,
    /// The frame was not addressed to us.
    OtherStation,
    /// The request was malformed or unsupported and answered with an error PDU.
    Rejected,
}

/// The slave's link-layer state.
pub struct Session {
    /// This slave's station address (DA must equal it).
    station: u8,
    /// The master we answer to. `None` accepts any source, which is the honest
    /// default: a bench harness may drive the line from station 0 or 5.
    master: Option<u8>,
    /// Negotiated application PDU size.
    pdu_length: u16,
    /// The reply buffered for the master's next SD1 poll.
    pending: Option<Vec<u8>>,
    /// Whether `pending` was already handed out once (drives nothing on the wire
    /// today, but keeps the FCB contract observable for tests and logs).
    polled: bool,
}

impl Session {
    /// A session bound to `station`, at the default PDU size.
    #[must_use]
    pub fn new(station: u8) -> Self {
        Self {
            station,
            master: None,
            pdu_length: DEFAULT_PDU,
            pending: None,
            polled: false,
        }
    }

    /// Restrict which master is answered.
    #[must_use]
    pub fn with_master(mut self, master: u8) -> Self {
        self.master = Some(master);
        self
    }

    /// Negotiated PDU length, clamped to what an SD2 can carry.
    #[must_use]
    pub fn pdu_length(&self) -> u16 {
        self.pdu_length
    }

    /// Whether a reply is waiting to be polled.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Feed one decoded frame; get back what to write.
    ///
    /// `store` is the byte image the read/write services act on.
    #[must_use = "a handled frame always produces an action, including Silence"]
    pub fn handle(&mut self, frame: Frame, store: &mut Store) -> (Reply, Handled) {
        match frame {
            Frame::Ack => (Reply::Silent, Handled::OtherStation),
            Frame::Data {
                delimiter: SD1,
                destination,
                source,
                control,
                payload,
            } => {
                if !payload.is_empty() || !self.for_me(destination, source) {
                    return (Reply::Silent, Handled::OtherStation);
                }
                self.poll(control, destination, source)
            }
            Frame::Data {
                delimiter: SD2,
                destination,
                source,
                control,
                payload,
            } => {
                if !self.for_me(destination, source) {
                    return (Reply::Silent, Handled::OtherStation);
                }
                if control != ppi::CTL_REQUEST {
                    // An SD2 that is not a request (e.g. a token frame) is not
                    // ours to answer.
                    return (Reply::Silent, Handled::OtherStation);
                }
                self.request(&payload, store, destination, source)
            }
            // SD3 is a token/DL-MA service frame; consume it, answer nothing.
            Frame::Data { .. } => (Reply::Silent, Handled::OtherStation),
        }
    }

    /// Step 3 of the exchange: hand out the buffered reply, or stay quiet.
    fn poll(&mut self, control: u8, destination: u8, source: u8) -> (Reply, Handled) {
        if control != ppi::CTL_POLL && control != ppi::CTL_POLL_ALT {
            return (Reply::Silent, Handled::OtherStation);
        }
        let Some(pdu) = self.pending.clone() else {
            return (Reply::Silent, Handled::OtherStation);
        };
        // Answer back to the poller, from us.
        let reply = match ppi::encode(SD2, source, destination, ppi::CTL_REPLY, &pdu) {
            Ok(frame) => frame,
            // The PDU was sized before it was buffered; if it somehow does not
            // fit, drop it rather than send a corrupt frame.
            Err(_) => {
                self.pending = None;
                return (Reply::Silent, Handled::Rejected);
            }
        };
        let outcome = if self.polled {
            Handled::Repoll
        } else {
            self.polled = true;
            Handled::Served
        };
        (Reply::Frame(reply), outcome)
    }

    /// Steps 1-2: accept a request, ack it, and buffer the answer for the poll.
    fn request(
        &mut self,
        payload: &[u8],
        store: &mut Store,
        destination: u8,
        source: u8,
    ) -> (Reply, Handled) {
        let reference = payload
            .get(4..6)
            .map(|raw| u16::from_be_bytes([raw[0], raw[1]]))
            .unwrap_or(0);
        let mut response = match Job::decode(payload) {
            Ok(job) => {
                let reference = job.reference;
                match job.request() {
                    Ok(request) => self.serve(request, store, reference),
                    Err(reject) => {
                        let (class, code) = reject.codes();
                        pdu::error(reference, class, code)
                    }
                }
            }
            // Error code 0x00: a header-level defect has nothing more specific
            // to report than its class, and inventing a code a real CPU would
            // not send is worse than sending none.
            Err(error) => pdu::error(reference, error_class(&error), 0x00),
        };
        let oversized = response.len() > usize::from(self.pdu_length);
        if oversized {
            // A reply that cannot fit the negotiated PDU is a defect in our own
            // framing. Answer it with the S7 error pair, and keep the
            // E5-then-poll cadence either way: a slave that grabs the bus out of
            // turn corrupts a real PPI master's receive state machine.
            response = pdu::error(
                reference,
                pdu::ERR_CLASS_APPLICATION,
                pdu::ERR_OBJECT_NONEXISTENT,
            );
        }
        self.pending = Some(response);
        self.polled = false;
        debug_assert!(destination <= ppi::MAX_STATION && source <= ppi::MAX_STATION);
        (
            Reply::Ack,
            if oversized {
                Handled::Rejected
            } else {
                Handled::Served
            },
        )
    }

    /// Run one accepted service against the image.
    fn serve(&mut self, request: Request<'_>, store: &mut Store, reference: u16) -> Vec<u8> {
        match request {
            Request::Setup { requested_pdu } => {
                let granted = requested_pdu.min(MAX_PDU);
                self.pdu_length = granted;
                pdu::setup_response(reference, granted)
            }
            Request::Read { spec } => {
                let Some(area) = area_of(spec.area) else {
                    return pdu::error(
                        reference,
                        pdu::ERR_CLASS_APPLICATION,
                        pdu::ERR_OBJECT_NONEXISTENT,
                    );
                };
                let Some((transport, len)) = item_width(spec) else {
                    return pdu::error(reference, pdu::ERR_CLASS_PROTOCOL, 0x00);
                };
                let payload = if spec.transport == pdu::W_BIT {
                    // A bit item reads `count` consecutive bits, one byte each.
                    // Reading only the first one made a 2-bit request look like a
                    // protocol error to the client (size mismatch).
                    let mut bits = Vec::with_capacity(usize::from(spec.count));
                    for offset in 0..u32::from(spec.count) {
                        match store.read_bit(
                            area,
                            (spec.address + offset) / 8,
                            ((spec.address + offset) % 8) as u8,
                        ) {
                            Some(on) => bits.push(u8::from(on)),
                            None => {
                                return item_error(
                                    reference,
                                    transport,
                                    crate::s7ppi::store::RET_ADDRESS_INVALID,
                                );
                            }
                        }
                    }
                    bits
                } else {
                    match store.read(area, spec.byte_start(), len) {
                        Some(bytes) => bytes,
                        None => {
                            return item_error(
                                reference,
                                transport,
                                crate::s7ppi::store::RET_ADDRESS_INVALID,
                            )
                        }
                    }
                };
                pdu::read_response(reference, transport, &payload)
            }
            Request::Write { spec, payload } => {
                let Some(area) = area_of(spec.area) else {
                    return pdu::error(
                        reference,
                        pdu::ERR_CLASS_APPLICATION,
                        pdu::ERR_OBJECT_NONEXISTENT,
                    );
                };
                let ok = if spec.transport == pdu::W_BIT {
                    // One payload byte per bit, mirroring the read path.
                    let mut all = true;
                    for (offset, &raw) in payload.iter().enumerate() {
                        let address = spec.address + offset as u32;
                        all &= store.write_bit(area, address / 8, (address % 8) as u8, raw != 0);
                    }
                    if all {
                        // A bit write only changed the image; without pushing it
                        // back into the model the next `sync_once` re-projects the
                        // stale model value over it and the write silently reverts.
                        let byte_start = spec.address / 8;
                        let span = (spec.address % 8 + u32::from(spec.count)).div_ceil(8);
                        store.writeback(area, byte_start, span as usize);
                    }
                    all
                } else {
                    let written = store.write_bytes(area, spec.byte_start(), payload);
                    if written {
                        store.writeback(area, spec.byte_start(), payload.len());
                    }
                    written
                };
                if ok {
                    pdu::write_response(reference)
                } else {
                    write_item_error(reference, crate::s7ppi::store::RET_ADDRESS_INVALID)
                }
            }
        }
    }
}

/// Map a wire area code back to the S7-200 area table.
fn area_of(code: u8) -> Option<PpiArea> {
    [
        PpiArea::S,
        PpiArea::Sm,
        PpiArea::Ai,
        PpiArea::Aq,
        PpiArea::C,
        PpiArea::T,
        PpiArea::I,
        PpiArea::Q,
        PpiArea::M,
        PpiArea::V,
    ]
    .into_iter()
    .find(|area| area.code() == code)
}

/// `(transport_size, byte_length)` a read item asks for.
///
/// Byte-addressed areas report the request's own transport size (so a client
/// that asked for `REAL` gets `07` back), while the item-indexed counter/timer
/// areas always answer with the 16-bit counter code.
fn item_width(spec: pdu::Spec) -> Option<(u8, usize)> {
    if spec.count == 0 {
        return None;
    }
    let width = pdu::transport_width(spec.transport)?;
    // The *response* transport size is a property of what a S7-200 sends, not an
    // echo of the request: byte and word reads are both answered as WORD (0x04)
    // with a bit count, a bit read as 0x03, and the indexed counter/timer areas
    // as the BCD/octet code. Echoing the request's own code (0x02 for a byte
    // read, 0x01 for a bit) is rejected by every client checked against — this
    // exact mistake was caught by the python-snap7 interop run.
    let transport = if spec.is_indexed() {
        pdu::T_OCTET
    } else if spec.transport == pdu::W_BIT {
        pdu::T_BIT
    } else {
        pdu::T_WORD
    };
    Some((transport, usize::from(spec.count).checked_mul(width)?))
}

/// A per-item failure inside an otherwise well-formed response: the S7 data
/// section carries the item return code with a zero-length payload.
fn item_error(reference: u16, transport: u8, code: u8) -> Vec<u8> {
    let data = [code, transport, 0x00, 0x00];
    pdu::ack_data(reference, &[pdu::FN_READ, 1], &data)
}

/// A per-item write failure: `Write Var` parameters plus one return code byte.
///
/// The write response data section is one byte per item (`FF` = success), not
/// the 4-byte read item header — answering a failed write with [`item_error`]
/// put `04 01` in the parameter section and made every client reject the reply
/// as a protocol error instead of surfacing the item code.
fn write_item_error(reference: u16, code: u8) -> Vec<u8> {
    pdu::ack_data(reference, &[pdu::FN_WRITE, 1], &[code])
}

/// Error class for a header-level decode failure.
fn error_class(error: &PduError) -> u8 {
    match error {
        PduError::NotAJob(_) => pdu::ERR_CLASS_APPLICATION,
        _ => pdu::ERR_CLASS_PROTOCOL,
    }
}

impl Session {
    /// Whether `destination` is us and `source` is a master we answer.
    fn for_me(&self, destination: u8, source: u8) -> bool {
        destination == self.station && self.master.is_none_or(|master| master == source)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sim_core::model::Model;

    use super::*;
    use crate::s7ppi::config::PpiMap;
    use crate::s7ppi::pdu::{
        ERR_CLASS_APPLICATION, ERR_CLASS_PROTOCOL, ERR_OBJECT_NONEXISTENT, FN_READ, FN_SETUP,
        FN_WRITE, TYPE_JOB, T_WORD,
    };
    use crate::s7ppi::ppi::{
        encode, encode_sd1, CTL_POLL, CTL_POLL_ALT, CTL_REQUEST, SD1, SD2, SD3,
    };

    const SLAVE: u8 = 2;
    const MASTER: u8 = 0;

    /// Hand-rolled job PDU. Deliberately *not* [`pdu::build`]: a test that
    /// encodes with the production builder only proves self-consistency, while
    /// these bytes are pinned against the two reference clients.
    fn job(reference: u16, params: &[u8], data: &[u8]) -> Vec<u8> {
        let mut out = vec![0x32, TYPE_JOB, 0, 0];
        out.extend_from_slice(&reference.to_be_bytes());
        out.extend_from_slice(&(params.len() as u16).to_be_bytes());
        out.extend_from_slice(&(data.len() as u16).to_be_bytes());
        out.extend_from_slice(params);
        out.extend_from_slice(data);
        out
    }

    /// A single-item S7-ANY read specification.
    fn read_params(area: u8, transport: u8, count: u16, bit_address: u32, db: u16) -> Vec<u8> {
        vec![
            FN_READ,
            1,
            0x12,
            0x0A,
            0x10,
            transport,
            (count >> 8) as u8,
            count as u8,
            (db >> 8) as u8,
            db as u8,
            area,
            (bit_address >> 16) as u8,
            (bit_address >> 8) as u8,
            bit_address as u8,
        ]
    }

    /// The data section of an AckData PDU (after the 12-byte header and params).
    fn data_of(pdu: &[u8]) -> &[u8] {
        let param_len = usize::from(u16::from_be_bytes([pdu[6], pdu[7]]));
        &pdu[12 + param_len..]
    }

    fn store_with(mappings: &[&str]) -> Store {
        let dir = std::env::temp_dir().join(format!(
            "s7ppi-session-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("plant.yaml");
        std::fs::write(
            &path,
            r#"
version: 1
plant: { id: s7ppi-session }
simulation: { tick_ms: 10, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: word, type: u16, kind: measurement, access: R, owner: source, default: 4660,
          source: { constant: { value: 4660 } } }
      - { id: word2, type: u16, kind: measurement, access: R, owner: source, default: 0,
          source: { constant: { value: 0 } } }
      - { id: real, type: f32, kind: measurement, access: R, owner: source, default: 1.5,
          source: { constant: { value: 1.5 } } }
      - { id: flag, type: bool, kind: status, access: R, owner: source, default: true,
          source: { constant: { value: true } } }
      - { id: client_flag, type: bool, kind: control, access: RW, owner: client, default: true }
devices:
  - { id: dev1, type: bench }
"#,
        )
        .expect("write plant");
        let model = Arc::new(Model::load(&path).expect("load"));
        let sim: &'static mut crate::simulation::SimulationHandle = Box::leak(Box::new(
            crate::simulation::SimulationHandle::new(model).expect("sim"),
        ));
        let _ = std::fs::remove_dir_all(dir);
        let maps: Vec<PpiMap> = mappings
            .iter()
            .map(|entry| serde_yaml::from_str(entry).expect("map fixture"))
            .collect();
        let mut store = Store::new(maps, sim.state().clone());
        store.sync_once();
        store
    }

    fn addressed(
        delimiter: u8,
        destination: u8,
        source: u8,
        control: u8,
        payload: Vec<u8>,
    ) -> Frame {
        Frame::Data {
            delimiter,
            destination,
            source,
            control,
            payload,
        }
    }

    /// Drive one full exchange: SD2 request (expect `E5`), then the SD1 poll,
    /// returning the PDU the slave buffered.
    fn exchange(session: &mut Session, store: &mut Store, pdu: &[u8]) -> Vec<u8> {
        let request = encode(SD2, SLAVE, MASTER, CTL_REQUEST, pdu).expect("request frame");
        let Frame::Data {
            destination,
            source,
            control,
            payload,
            ..
        } = ppi::decode(&request).expect("request decodes")
        else {
            unreachable!("SD2 is addressed")
        };
        let (reply, _) =
            session.handle(addressed(SD2, destination, source, control, payload), store);
        assert_eq!(reply, Reply::Ack, "every request is acked with E5 first");
        let poll = encode_sd1(SLAVE, MASTER, CTL_POLL).expect("poll frame");
        let Frame::Data {
            destination,
            source,
            control,
            payload,
            ..
        } = ppi::decode(&poll).expect("poll decodes")
        else {
            unreachable!("SD1 is addressed")
        };
        let (reply, outcome) =
            session.handle(addressed(SD1, destination, source, control, payload), store);
        assert_eq!(outcome, Handled::Served);
        let Reply::Frame(frame) = reply else {
            panic!("the poll must be answered, got {reply:?}");
        };
        let Frame::Data {
            delimiter,
            destination,
            source,
            control,
            payload,
        } = ppi::decode(&frame).expect("reply decodes")
        else {
            unreachable!("reply is addressed")
        };
        assert_eq!(delimiter, SD2);
        // The answer goes back to the master, sourced by the slave.
        assert_eq!((destination, source), (MASTER, SLAVE));
        assert_eq!(control, ppi::CTL_REPLY);
        payload
    }

    #[test]
    fn setup_negotiates_and_clamps_the_pdu() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&["{point: dev1.word, area: v, byte: 0, type: u16}"]);
        let reply = exchange(
            &mut session,
            &mut store,
            &job(5, &[FN_SETUP, 0, 0, 1, 0, 1, 0, 0xF0], &[]),
        );
        assert_eq!(&reply[12..], &[FN_SETUP, 0, 0, 1, 0, 1, 0, 0xF0]);
        assert_eq!(u16::from_be_bytes([reply[4], reply[5]]), 5);
        assert_eq!(session.pdu_length(), 240);

        // A master asking for more than an SD2 can carry is clamped, not lied to.
        let reply = exchange(
            &mut session,
            &mut store,
            &job(6, &[FN_SETUP, 0, 0, 1, 0, 1, 0xFF, 0xFF], &[]),
        );
        assert_eq!(&reply[18..20], &[0x00, MAX_PDU as u8]);
        assert_eq!(session.pdu_length(), MAX_PDU);
    }

    #[test]
    fn reads_analog_items_from_the_image() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&["{point: dev1.word, area: ai, byte: 0, type: i16}"]);
        assert!(store.write_bytes(PpiArea::Ai, 0, &[0x12, 0x34]));
        // AIW0 as one 16-bit item: transport 0x04, byte address 0 => bit address 0.
        let reply = exchange(
            &mut session,
            &mut store,
            &job(11, &read_params(0x06, T_WORD, 1, 0, 0), &[]),
        );
        assert_eq!(&reply[12..14], &[FN_READ, 1]);
        // return FF, transport 04, 2 bytes = 16 bits, then the value.
        assert_eq!(&reply[14..], &[0xFF, T_WORD, 0x00, 0x10, 0x12, 0x34]);
        assert_eq!(
            u16::from_be_bytes([reply[8], reply[9]]),
            6,
            "data section length"
        );
    }

    #[test]
    fn reading_past_the_mapped_window_answers_the_item_error_code() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&["{point: dev1.word, area: ai, byte: 0, type: i16}"]);
        // Two words from a one-word image: the PDU is accepted, the item fails.
        let reply = exchange(
            &mut session,
            &mut store,
            &job(12, &read_params(0x06, T_WORD, 2, 0, 0), &[]),
        );
        assert_eq!(&reply[10..12], &[0, 0], "no header error");
        assert_eq!(
            &reply[14..18],
            &[crate::s7ppi::store::RET_ADDRESS_INVALID, T_WORD, 0, 0]
        );
        assert_eq!(reply.len(), 18, "a failed item carries no payload");
        // An area that is not mapped at all fails the same way.
        let reply = exchange(
            &mut session,
            &mut store,
            &job(13, &read_params(0x07, T_WORD, 1, 0, 0), &[]),
        );
        assert_eq!(reply[14], crate::s7ppi::store::RET_ADDRESS_INVALID);
    }

    #[test]
    fn a_write_lands_in_the_image() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&["{point: dev1.word, area: v, byte: 0, type: u16}"]);
        let params = vec![
            FN_WRITE, 1, 0x12, 0x0A, 0x10, T_WORD, 0, 1, 0, 1, 0x84, 0, 0, 0,
        ];
        let data = vec![0x00, T_WORD, 0x00, 0x10, 0x11, 0x22];
        let reply = exchange(&mut session, &mut store, &job(21, &params, &data));
        assert_eq!(&reply[12..], &[FN_WRITE, 1, 0xFF]);
        assert_eq!(store.read(PpiArea::V, 0, 2).unwrap(), vec![0x11, 0x22]);
    }

    #[test]
    fn a_repeat_poll_gets_the_same_reply_again() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&["{point: dev1.word, area: v, byte: 0, type: u16}"]);
        let first = exchange(
            &mut session,
            &mut store,
            &job(9, &[FN_SETUP, 0, 0, 1, 0, 1, 0, 0xF0], &[]),
        );
        assert!(
            session.has_pending(),
            "the reply stays buffered after one poll"
        );

        // The master missed the answer and polls again with the FCB bit set.
        let (reply, outcome) = session.handle(
            addressed(SD1, SLAVE, MASTER, CTL_POLL_ALT, Vec::new()),
            &mut store,
        );
        assert_eq!(outcome, Handled::Repoll);
        let Reply::Frame(frame) = reply else {
            panic!("the repeat poll must be answered");
        };
        let Frame::Data { payload, .. } = ppi::decode(&frame).unwrap() else {
            unreachable!()
        };
        assert_eq!(payload, first, "the same PDU is re-sent verbatim");
    }

    #[test]
    fn a_new_request_replaces_the_buffered_reply() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&["{point: dev1.word, area: v, byte: 0, type: u16}"]);
        let first = exchange(
            &mut session,
            &mut store,
            &job(1, &[FN_SETUP, 0, 0, 1, 0, 1, 0, 0xF0], &[]),
        );
        let second = exchange(
            &mut session,
            &mut store,
            &job(2, &[FN_SETUP, 0, 0, 1, 0, 1, 0, 0xF0], &[]),
        );
        assert_eq!(first.len(), second.len());
        assert_eq!(
            u16::from_be_bytes([second[4], second[5]]),
            2,
            "reference advanced"
        );
    }

    #[test]
    fn frames_for_another_station_are_ignored_silently() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&["{point: dev1.word, area: v, byte: 0, type: u16}"]);
        let (reply, outcome) = session.handle(
            addressed(
                SD2,
                7,
                MASTER,
                CTL_REQUEST,
                [FN_SETUP, 0, 0, 1, 0, 1, 0, 0xF0].to_vec(),
            ),
            &mut store,
        );
        assert_eq!(reply, Reply::Silent);
        assert_eq!(outcome, Handled::OtherStation);
        assert!(!session.has_pending());
    }

    #[test]
    fn a_poll_with_nothing_buffered_stays_quiet() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&["{point: dev1.word, area: v, byte: 0, type: u16}"]);
        let (reply, outcome) = session.handle(
            addressed(SD1, SLAVE, MASTER, CTL_POLL, Vec::new()),
            &mut store,
        );
        assert_eq!(reply, Reply::Silent);
        assert_eq!(outcome, Handled::OtherStation);
    }

    #[test]
    fn an_unknown_service_is_answered_with_an_error_pdu() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&["{point: dev1.word, area: v, byte: 0, type: u16}"]);
        // Function 0x1A (upload) is well formed but out of scope here.
        let reply = exchange(&mut session, &mut store, &job(33, &[0x1A, 1], &[]));
        assert_eq!(&reply[6..8], &[0, 0], "an error response carries no params");
        assert_eq!(
            &reply[10..12],
            &[ERR_CLASS_APPLICATION, ERR_OBJECT_NONEXISTENT]
        );
        assert_eq!(
            u16::from_be_bytes([reply[4], reply[5]]),
            33,
            "reference echoes"
        );
    }

    #[test]
    fn a_garbage_sd2_payload_gets_a_protocol_error() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&["{point: dev1.word, area: v, byte: 0, type: u16}"]);
        // Right reference, but no S7 protocol id.
        let reply = exchange(
            &mut session,
            &mut store,
            &[0x00, 0x01, 0, 0, 0, 7, 0, 0, 0, 0],
        );
        assert_eq!(
            &reply[10..12],
            &[ERR_CLASS_PROTOCOL, 0x00],
            "a header defect reports its class and no invented code"
        );
        assert_eq!(
            u16::from_be_bytes([reply[4], reply[5]]),
            7,
            "reference echoes"
        );
    }

    #[test]
    fn a_multi_item_read_is_refused_rather_than_half_answered() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&["{point: dev1.word, area: v, byte: 0, type: u16}"]);
        let mut params = read_params(0x84, T_WORD, 1, 0, 1);
        params[1] = 2; // item count 2, but only one specification follows
        let reply = exchange(&mut session, &mut store, &job(40, &params, &[]));
        assert_eq!(
            &reply[10..12],
            &[ERR_CLASS_APPLICATION, ERR_OBJECT_NONEXISTENT]
        );
    }

    #[test]
    fn an_sd3_service_frame_is_consumed_without_an_answer() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&["{point: dev1.word, area: v, byte: 0, type: u16}"]);
        let (reply, outcome) =
            session.handle(addressed(SD3, SLAVE, MASTER, 0x3B, vec![0; 8]), &mut store);
        assert_eq!(reply, Reply::Silent);
        assert_eq!(outcome, Handled::OtherStation);
    }

    #[test]
    fn a_stray_ack_is_ignored() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&["{point: dev1.word, area: v, byte: 0, type: u16}"]);
        let (reply, _) = session.handle(Frame::Ack, &mut store);
        assert_eq!(reply, Reply::Silent);
    }

    #[test]
    fn master_filter_is_honoured() {
        let mut session = Session::new(SLAVE).with_master(5);
        let mut store = store_with(&["{point: dev1.word, area: v, byte: 0, type: u16}"]);
        let (reply, _) = session.handle(
            addressed(
                SD2,
                SLAVE,
                MASTER,
                CTL_REQUEST,
                [FN_SETUP, 0, 0, 1, 0, 1, 0, 0xF0].to_vec(),
            ),
            &mut store,
        );
        assert_eq!(
            reply,
            Reply::Silent,
            "station 0 is not the configured master"
        );
        let (reply, _) = session.handle(
            addressed(
                SD2,
                SLAVE,
                5,
                CTL_REQUEST,
                [FN_SETUP, 0, 0, 1, 0, 1, 0, 0xF0].to_vec(),
            ),
            &mut store,
        );
        assert_eq!(reply, Reply::Ack, "station 5 is");
    }

    #[test]
    fn reads_and_writes_counters_at_their_wire_offset() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&[
            "{point: dev1.word, area: c, byte: 3, type: u16}",
            "{point: dev1.word2, area: c, byte: 4, type: u16}",
        ]);
        // The store puts element 3 at wire bytes 6..8 (its documented contract);
        // the session must translate the element index, not use it as a byte
        // offset, or element 3 would read the zero bytes at 3..5.
        let reply = exchange(
            &mut session,
            &mut store,
            &job(51, &read_params(0x1E, 0x1E, 1, 3, 0), &[]),
        );
        let data = data_of(&reply);
        assert_eq!(data[1], pdu::T_OCTET, "counters answer with the octet code");
        assert_eq!(&data[4..6], &[0x12, 0x34], "4660 from element 3");

        // Writing element 4 lands at 8..10, not at 4..6.
        let params = vec![5, 1, 0x12, 0x0A, 0x10, 0x1E, 0, 1, 0, 0, 0x1E, 0, 0, 4];
        let data = vec![0x00, 0x09, 0x00, 0x02, 0xAA, 0xBB];
        let reply = exchange(&mut session, &mut store, &job(52, &params, &data));
        assert_eq!(&reply[12..], &[FN_WRITE, 1, 0xFF]);
        assert_eq!(store.read(PpiArea::C, 8, 2).unwrap(), vec![0xAA, 0xBB]);
        assert_eq!(
            store.read(PpiArea::C, 4, 2).unwrap(),
            vec![0x00, 0x00],
            "element 2 untouched"
        );
    }

    #[test]
    fn reads_a_real_as_four_bytes() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&["{point: dev1.real, area: v, byte: 0, type: f32}"]);
        // A REAL request carries 0x08 (S7-ANY REAL), not the 0x07 that DINT uses
        // and not the 0x07 a data section would carry.
        let reply = exchange(
            &mut session,
            &mut store,
            &job(61, &read_params(0x84, 0x08, 1, 0, 1), &[]),
        );
        let data = data_of(&reply);
        assert_eq!(data[1], pdu::T_WORD, "answered as WORD");
        assert_eq!(
            u16::from_be_bytes([data[2], data[3]]),
            32,
            "4 bytes = 32 bits"
        );
        assert_eq!(&data[4..8], &[0x3F, 0xC0, 0x00, 0x00], "f32 1.5");
    }

    #[test]
    fn reads_several_bits_in_one_item() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&["{point: dev1.flag, area: sm, byte: 0, bit: 0, type: bool}"]);
        // SM0.0 is the bool point (true); SM0.1 is untouched (false). A two-bit
        // item must answer two bytes, not one.
        let reply = exchange(
            &mut session,
            &mut store,
            &job(71, &read_params(0x05, 0x01, 2, 0, 0), &[]),
        );
        let data = data_of(&reply);
        assert_eq!(data[1], pdu::T_BIT, "bit transport");
        assert_eq!(u16::from_be_bytes([data[2], data[3]]), 2, "two bits");
        assert_eq!(&data[4..6], &[1, 0]);
    }

    #[test]
    fn bit_write_pushes_back_to_the_model() {
        let mut session = Session::new(SLAVE);
        let mut store =
            store_with(&["{point: dev1.client_flag, area: sm, byte: 0, bit: 0, type: bool}"]);
        let params = vec![5, 1, 0x12, 0x0A, 0x10, 0x01, 0, 1, 0, 0, 0x05, 0, 0, 0];
        let data = vec![0x00, 0x03, 0x00, 0x01, 0x00];
        let reply = exchange(&mut session, &mut store, &job(72, &params, &data));
        assert_eq!(&reply[12..], &[FN_WRITE, 1, 0xFF]);
        assert_eq!(store.read_bit(PpiArea::Sm, 0, 0), Some(false));
        // Before the writeback fix, sync_once saw model=true and image=false and
        // restored the bit to true; now the model already holds false.
        assert_eq!(store.sync_once(), 0, "writeback 后同步不应回滚");
        assert_eq!(store.read_bit(PpiArea::Sm, 0, 0), Some(false));
    }

    #[test]
    fn write_out_of_range_answers_a_write_shaped_item_error() {
        let mut session = Session::new(SLAVE);
        let mut store = store_with(&["{point: dev1.word, area: v, byte: 0, type: u16}"]);
        // V byte 10 is outside the image sized from the mapping at byte 0.
        let params = vec![5, 1, 0x12, 0x0A, 0x10, 0x04, 0, 1, 0, 1, 0x84, 0, 0, 80];
        let data = vec![0x00, 0x04, 0x00, 0x10, 0x13, 0x37];
        let reply = exchange(&mut session, &mut store, &job(73, &params, &data));
        assert_eq!(
            &reply[12..],
            &[FN_WRITE, 1, 0x0A],
            "写失败必须是写响应形状（参数 05 01 + 单字节返回码）"
        );
    }
}
