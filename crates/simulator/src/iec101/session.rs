//! IEC 60870-5-101 unbalanced-slave session: the FCB-gated link state machine,
//! the class-1 queue, and the change-diff scan.
//!
//! The link-control semantics (FCB/FCV gating, function-code answers) and the
//! class-1 queue discipline follow the standard; the *state machine is a pure
//! function of `(Session, Frame, map, state)` returning the bytes to write*, so
//! the whole unbalanced protocol can be unit-tested without opening a port, and
//! the worker in [`crate::iec101::server`] only moves bytes.
//!
//! Event model — the inverse of the 104 driver: an unbalanced slave never
//! transmits unprompted. Spontaneous changes, command confirms, clock-sync
//! echoes and the GI stream all land in the class-1 queue, and the master
//! drains it one ASDU per `FC=10` poll. The only immediate wire replies are
//! link-level fixed frames (ACK, link status, no-data).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use sim_core::iec101_map::{Iec101Map, Iec101Point};
use sim_core::value::{DataType, Value};
use sim_core::write::WriteSource;

use crate::iec101::{asdu101, ft12};
use crate::iec104::asdu as asdu104;
use crate::iec104::server::{project_element, qds, value_as_f64};
use crate::simulation::SimulationState;

/// Class-1 queue capacity: ASDU bodies. Overflow evicts the oldest entry,
/// because the newest state always wins — a master polling at any reasonable
/// cadence drains far less than a fast tick produces.
pub const QUEUE_CAP: usize = 1024;

/// Master→slave function codes (IEC 60870-5-2 unbalanced subset).
const FC_RESET_LINK: u8 = 0;
const FC_SEND_CONFIRM: u8 = 3;
const FC_SEND_NO_REPLY: u8 = 4;
const FC_LINK_STATUS: u8 = 9;
const FC_CLASS1: u8 = 10;
const FC_CLASS2: u8 = 11;

/// Slave→master function codes.
const FC_RESP_ACK: u8 = 0;
const FC_RESP_USER_DATA: u8 = 8;
const FC_RESP_NO_DATA: u8 = 9;
const FC_RESP_STATUS: u8 = 11;
const FC_RESP_NOT_IMPL: u8 = 15;

/// Control-byte (C field) bits: PRM bit6, FCB (send) / ACD (answer) bit5,
/// FCV (send) / DFC (answer) bit4, function code in bits 3..0.
const PRM: u8 = 0x40;
const FCB: u8 = 0x20;
const FCV: u8 = 0x10;
const FC_MASK: u8 = 0x0F;
/// ACD — access demand: "my class-1 queue still holds data".
const ACD: u8 = 0x20;

/// Rejected-but-plausible commands answer with the type id of the violation as
/// their cause, the same pseudo-code convention the 104 driver uses.
const PSEUDO_UNKNOWN_TYPE: u8 = 44;
const PSEUDO_UNKNOWN_COT: u8 = 45;
const PSEUDO_UNKNOWN_CA: u8 = 46;

/// One queued ASDU. GI boundary markers (the ActCon/ActTerm pair bracketing an
/// interrogation stream) carry dialogue semantics — losing one leaves the master
/// unable to terminate the GI — so overflow evicts events first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueKind {
    /// GI ActCon / ActTerm echo, protected from event pressure.
    Boundary,
    /// Spontaneous events, GI data, command echoes, rejects.
    Event,
}

#[derive(Debug)]
struct QueueEntry {
    asdu: Vec<u8>,
    kind: QueueKind,
}

/// One unbalanced FT1.2 session. Deliberately a plain struct so [`Session::handle_frame`]
/// is testable with no thread, no port and no async runtime.
pub struct Session {
    /// Link-layer FCB the next `FCV=1` master frame must carry. A link reset
    /// primes it to `true` and every accepted `FCV=1` frame flips it.
    expected_fcb: bool,
    /// Wire bytes of the reply to the last accepted `FCV=1` request, replayed
    /// verbatim when the master retransmits with a stale FCB (it lost our
    /// answer). Cleared when the gated exchange produced no reply.
    last_response: Option<Vec<u8>>,
    /// Class-1 queue of ASDU bodies, FIFO, drained one per `FC=10` poll.
    queue: VecDeque<QueueEntry>,
    /// FT1.2 link address (the frame's A field) this session answers to. This is
    /// the *link* address; the ASDU common address lives per point in the
    /// projection exactly like 104, so one line can serve several CAs.
    link_addr: u8,
    /// CAs this session's projection exposes. A command naming any other CA is
    /// refused rather than interpreted against someone else's point table.
    known_cas: BTreeSet<u8>,
    /// Model version the projection memory belongs to: a new version may have
    /// recycled addresses, so the change-diff memory is dropped when it moves.
    projection_version: u64,
    cap: usize,
    /// Events evicted by overflow; the worker samples this to log.
    pub dropped: u32,
    /// Boundary markers evicted in the nothing-but-boundaries case.
    pub dropped_boundary: u32,
    /// `(ioa, ti)` of commands currently in the *selected* state. Selection is
    /// per session, the 101 twin of the 104 per-connection set.
    pending_selects: BTreeSet<(u32, u8)>,
    /// Last value queued per `(ca, ioa)`, the change-diff memory.
    last_sent: BTreeMap<(u8, u32), (f64, u8)>,
}

impl Session {
    #[must_use]
    pub fn new(link_addr: u8, map: &Iec101Map) -> Self {
        Self::with_capacity(link_addr, map, QUEUE_CAP)
    }

    #[must_use]
    pub fn with_capacity(link_addr: u8, map: &Iec101Map, cap: usize) -> Self {
        Self {
            expected_fcb: true,
            last_response: None,
            queue: VecDeque::new(),
            link_addr,
            known_cas: map.addresses(),
            projection_version: 0,
            cap,
            dropped: 0,
            dropped_boundary: 0,
            pending_selects: BTreeSet::new(),
            last_sent: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn link_addr(&self) -> u8 {
        self.link_addr
    }

    /// Bytes waiting in the class-1 queue.
    #[must_use]
    pub fn queued(&self) -> usize {
        self.queue.len()
    }

    /// Enqueue one ASDU under the cap discipline: overflow evicts the oldest
    /// event, and only when nothing but boundary markers is left does the
    /// oldest boundary go.
    pub fn push_capped(&mut self, asdu: Vec<u8>, kind: QueueKind) {
        while self.queue.len() >= self.cap {
            match self
                .queue
                .iter()
                .position(|entry| entry.kind == QueueKind::Event)
            {
                Some(index) => {
                    self.queue.remove(index);
                    self.dropped += 1;
                }
                None => {
                    if self.queue.pop_front().is_none() {
                        break; // cap == 0: nothing to evict
                    }
                    self.dropped_boundary += 1;
                }
            }
        }
        self.queue.push_back(QueueEntry { asdu, kind });
    }

    /// Process one decoded master frame and return the wire bytes to send
    /// immediately (0 or 1 frames). Everything at the application layer rides
    /// the class-1 queue instead — that is what "unbalanced" means.
    ///
    /// Admission order: link-address filter → PRM check → RESET legality →
    /// FCV/FCB gate → function code.
    pub fn handle_frame(
        &mut self,
        frame: ft12::Frame,
        map: &Iec101Map,
        state: &SimulationState,
    ) -> Vec<Vec<u8>> {
        let (c, addr, body) = match frame {
            ft12::Frame::Fixed { c, addr } => (c, addr, None),
            ft12::Frame::Variable { c, addr, asdu } => (c, addr, Some(asdu)),
            // Receive-direction curiosity: an unbalanced master never sends E5,
            // and this slave certainly does not answer one.
            ft12::Frame::SingleChar => return Vec::new(),
        };
        if addr != self.link_addr {
            return Vec::new();
        }
        // A frame without PRM is slave-shaped — our own answer echoed back.
        if c & PRM == 0 {
            return Vec::new();
        }
        let fc = c & FC_MASK;
        let fcv = c & FCV != 0;
        let fcb = c & FCB != 0;
        // RESET is only legal with FCB=0/FCV=0, and that is checked *before* the
        // gate so an illegal reset never churns the FCB expectation.
        if fc == FC_RESET_LINK && (fcv || fcb) {
            return Vec::new();
        }
        if fcv {
            if fcb != self.expected_fcb {
                // Stale duplicate: the master lost our answer and retransmitted.
                // Replay it, or stay silent when there is nothing truthful to
                // replay (fresh session).
                return self
                    .last_response
                    .clone()
                    .map(|reply| vec![reply])
                    .unwrap_or_default();
            }
            self.expected_fcb = !self.expected_fcb;
        }
        let replies = self.dispatch(fc, body, map, state);
        // Only FCV=1 exchanges feed the dedup cache: RESET and link status are
        // stateless recomputations and must not overwrite a gated reply. An
        // FCV=1 exchange with no reply clears the cache, otherwise a
        // retransmission would replay data the master never asked for again.
        if fcv {
            self.last_response = replies.last().cloned();
        }
        replies
    }

    /// Drain the pending class-1 diff into the queue. Called once per worker
    /// cadence; every mapped point whose `(value, quality)` pair moved since the
    /// last scan is queued with COT=3.
    ///
    /// `model_version` changing means the projection is new, so the diff memory
    /// is dropped and everything is re-emitted — a recycled IOA must never be
    /// suppressed by the bits of the point that used to own it.
    pub fn scan_changes(
        &mut self,
        map: &Iec101Map,
        state: &SimulationState,
        model_version: u64,
    ) -> usize {
        if self.projection_version != model_version {
            self.projection_version = model_version;
            self.last_sent.clear();
        }
        let mut queued = 0;
        let snapshot = state.snapshot();
        for point in &map.points {
            let Some(value) = snapshot
                .device(&point.device)
                .and_then(|device| device.get(&point.variable))
            else {
                continue;
            };
            let current = (value_as_f64(value), qds(value));
            let key = (point.ca, point.ioa);
            if self.last_sent.get(&key) == Some(&current) {
                continue;
            }
            self.last_sent.insert(key, current);
            self.push_capped(
                monitored_asdu(point, value, asdu104::COT_SPONTANEOUS),
                QueueKind::Event,
            );
            queued += 1;
        }
        queued
    }

    fn dispatch(
        &mut self,
        fc: u8,
        body: Option<Vec<u8>>,
        map: &Iec101Map,
        state: &SimulationState,
    ) -> Vec<Vec<u8>> {
        match fc {
            FC_RESET_LINK => {
                // A link reset resets the *link*: FCB expectation and the dedup
                // cache. Queued application data survives — this is not an
                // application reset.
                self.expected_fcb = true;
                self.last_response = None;
                vec![self.fixed(FC_RESP_ACK)]
            }
            FC_SEND_CONFIRM => {
                // Two-step contract of every FC=3 exchange: the link ACK goes out
                // now, the application answer rides the class-1 queue.
                let ack = self.fixed(FC_RESP_ACK);
                if let Some(asdu) = body {
                    self.enqueue_application(&asdu, map, state);
                }
                vec![ack]
            }
            // FC=4 asks for no reply — the function's own semantics, unicast or
            // broadcast. Phase 1 executes no broadcast command (no reply path).
            FC_SEND_NO_REPLY => Vec::new(),
            FC_LINK_STATUS => vec![self.fixed(FC_RESP_STATUS)],
            FC_CLASS1 => match self.queue.pop_front() {
                // ACD reports the queue state *after* this pop, so the master
                // learns whether another poll is worthwhile.
                Some(entry) => vec![ft12::build_variable(
                    self.answer_c(FC_RESP_USER_DATA),
                    self.link_addr,
                    &entry.asdu,
                )],
                None => vec![self.fixed(FC_RESP_NO_DATA)],
            },
            // No class-2 data is defined for this slave.
            FC_CLASS2 => vec![self.fixed(FC_RESP_NO_DATA)],
            _ => vec![self.fixed(FC_RESP_NOT_IMPL)],
        }
    }

    /// FC=3 application arm: peel the ASDU and queue the reply (or the whole GI
    /// stream). The link ACK is not queued — it already went out.
    fn enqueue_application(&mut self, asdu: &[u8], map: &Iec101Map, state: &SimulationState) {
        let Ok(peeled) = asdu101::peel(asdu) else {
            // Structurally impossible (shorter than head + one IOA). The link ACK
            // already went out; there is nothing to interpret or echo.
            return;
        };
        if !self.known_cas.contains(&(peeled.ca as u8)) {
            self.push_echo(asdu, PSEUDO_UNKNOWN_CA | asdu104::pn::NEG, QueueKind::Event);
            return;
        }
        match peeled.ti {
            asdu104::TI_C_IC => self.enqueue_gi(asdu, &peeled, map, state),
            asdu104::TI_C_CS => {
                // The verdict matrix is shared with 104: accept answers 7 with
                // the received CP56 bytes echoed back in the whole-frame echo.
                if let Some(cot) = asdu104::check_clock_sync(&peeled).response_cot() {
                    self.push_echo(asdu, cot, QueueKind::Event);
                }
            }
            ti @ 45..=51 => {
                let control = (peeled.cot == asdu104::COT_ACTIVATION)
                    .then(|| asdu104::decode_control(&peeled))
                    .flatten();
                let Some(control) = control.filter(|c| c.ti() == ti) else {
                    // Nothing decodable: a malformed element, an unsupported
                    // type, or a cause that is not an activation. Negative
                    // posture, same gate as 104.
                    let reply = match peeled.cot {
                        asdu104::COT_ACTIVATION => asdu104::COT_ACTCON | asdu104::pn::NEG,
                        asdu104::COT_DEACT => asdu104::COT_DEACTCON | asdu104::pn::NEG,
                        _ => PSEUDO_UNKNOWN_COT | asdu104::pn::NEG,
                    };
                    self.push_echo(asdu, reply, QueueKind::Event);
                    return;
                };
                self.enqueue_control(control, asdu, peeled.ca as u8, map, state);
            }
            _ => self.push_echo(
                asdu,
                PSEUDO_UNKNOWN_TYPE | asdu104::pn::NEG,
                QueueKind::Event,
            ),
        }
    }

    /// Control arm: execute one of the seven untimed control types against the
    /// shared model, step for step the 104 gate. Both faces therefore write
    /// identical truth values for identical wire bytes.
    ///
    /// Every refusal answers 7|NEG and touches nothing:
    /// 1. the IOA must map here *with the matching monitored type*;
    /// 2. the mapping must carry `access: read_write`;
    /// 3. the element must be legal (DCS/RCS 0/3 and a non-finite setpoint refuse);
    /// 4. select confirms and writes nothing; execute after a matching select
    ///    confirms **and** closes with ACTTERM.
    ///
    /// Time-tagged commands (58..=64) never reach here — the decode step only
    /// recognises the untimed shapes, so those keep the negative posture above.
    fn enqueue_control(
        &mut self,
        control: asdu104::Control,
        asdu: &[u8],
        peeled_ca: u8,
        map: &Iec101Map,
        state: &SimulationState,
    ) {
        let deny = |session: &mut Self| {
            session.push_echo(
                asdu,
                asdu104::COT_ACTCON | asdu104::pn::NEG,
                QueueKind::Event,
            );
        };
        let Some(point) = map
            .get(peeled_ca, control.ioa())
            .filter(|point| point.ti == control.monitor_ti() && point.writable)
        else {
            deny(self);
            return;
        };
        let current = state
            .value(&point.device, &point.variable)
            .map(|value| value_as_f64(&value))
            .unwrap_or(0.0);
        let asdu104::CommandOutcome::Write(value) = asdu104::apply_control(control, current) else {
            deny(self);
            return;
        };
        let key = (control.ioa(), control.ti());
        if control.select() {
            self.pending_selects.insert(key);
            self.push_echo(asdu, asdu104::COT_ACTCON, QueueKind::Event);
            return;
        }
        let was_selected = self.pending_selects.remove(&key);
        let value = if point.data_type == DataType::Bool {
            Value::Bool(value != 0.0)
        } else {
            Value::Float(value)
        };
        if state
            .write(&point.device, &point.variable, value, WriteSource::Protocol)
            .is_err()
        {
            // The model refused (range, owner, quality policy). The protocol
            // face must not pretend otherwise.
            deny(self);
            return;
        }
        self.push_echo(asdu, asdu104::COT_ACTCON, QueueKind::Event);
        // The scan memory stays as it was: the written value is new to the scan
        // too, so the next scan announces it with COT=3 — same as 104, where the
        // write feeds the per-connection diff cache.
        if was_selected {
            self.push_echo(asdu, asdu104::COT_ACTTERM, QueueKind::Event);
        }
        // The written value is new to the change scan as well, so the next scan
        // announces it with COT=3 — the master sees its own write come back.
    }

    /// GI arm: ActCon → interrogated data in `(ti, ioa)` order → ActTerm.
    fn enqueue_gi(
        &mut self,
        asdu: &[u8],
        peeled: &asdu104::CmdPeel,
        map: &Iec101Map,
        state: &SimulationState,
    ) {
        match peeled.cot {
            asdu104::COT_ACTIVATION => match asdu104::check_gi(peeled) {
                asdu104::GiVerdict::Accept => {
                    self.push_echo(asdu, asdu104::COT_ACTCON, QueueKind::Boundary);
                    // A GI addresses one common address, so only that CA's
                    // points stream back under it.
                    let requested = peeled.ca as u8;
                    let snapshot = state.snapshot();
                    for point in gi_order(map).iter().filter(|point| point.ca == requested) {
                        let Some(value) = snapshot
                            .device(&point.device)
                            .and_then(|device| device.get(&point.variable))
                        else {
                            continue;
                        };
                        self.last_sent
                            .insert((point.ca, point.ioa), (value_as_f64(value), qds(value)));
                        self.push_capped(
                            monitored_asdu(point, value, asdu104::COT_INTERROGATED),
                            QueueKind::Event,
                        );
                    }
                    self.push_echo(asdu, asdu104::COT_ACTTERM, QueueKind::Boundary);
                }
                // Every other verdict answers 7|NEG like the 104 gate. A reject
                // is a one-shot terminal reply, not a stream boundary.
                _ => self.push_echo(
                    asdu,
                    asdu104::COT_ACTCON | asdu104::pn::NEG,
                    QueueKind::Event,
                ),
            },
            asdu104::COT_DEACT => self.push_echo(asdu, asdu104::COT_DEACTCON, QueueKind::Event),
            _ => self.push_echo(
                asdu,
                PSEUDO_UNKNOWN_COT | asdu104::pn::NEG,
                QueueKind::Event,
            ),
        }
    }

    fn push_echo(&mut self, received: &[u8], cot: u8, kind: QueueKind) {
        if let Some(echo) = asdu101::build_response_echo(received, cot) {
            self.push_capped(echo, kind);
        }
    }

    /// A fixed-length slave frame with the ACD bit reflecting the queue.
    fn fixed(&self, fc: u8) -> Vec<u8> {
        ft12::build_fixed(self.answer_c(fc), self.link_addr)
    }

    fn answer_c(&self, fc: u8) -> u8 {
        fc | (u8::from(!self.queue.is_empty()) * ACD)
    }
}

/// GI emission order: mapped points sorted ascending by `(CA, ASDU type, IOA)`,
/// the 101 twin of the 104 adapter's ordering.
fn gi_order(map: &Iec101Map) -> Vec<&Iec101Point> {
    let mut points: Vec<&Iec101Point> = map.points.iter().collect();
    points.sort_by_key(|point| (point.ca, point.ti, point.ioa));
    points
}

/// One monitor-direction ASDU: shared element encoder + the 101 head layout.
fn monitored_asdu(point: &Iec101Point, value: &sim_core::data::DataValue, cot: u8) -> Vec<u8> {
    let element = project_element(point.ti, point.data_type, value);
    asdu101::assemble_monitored(point.ti, cot, point.ca, point.ioa, &element)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use sim_core::model::Model;

    use super::*;
    use crate::simulation::SimulationHandle;

    const LINK: u8 = 0x01;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "simulator-v2-iec101-session-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// One device with a writable single-point, a writable setpoint and a
    /// source-owned measurement, so permission / range / cause gates all have a
    /// target. `mon` also gives the change scan something it cannot write.
    fn project(dir: &Path) -> PathBuf {
        let path = dir.join("plant.yaml");
        fs::write(
            &path,
            r#"
version: 1
plant: { id: iec101-session }
simulation: { tick_ms: 10, clock: virtual, epoch_ms: 0 }
rest: { enabled: false }
device_types:
  bench:
    variables:
      - { id: sw, type: bool, kind: control, access: RW, owner: client, default: false,
          bindings: { iec101: { ioa: 10, access: read_write } } }
      - { id: sp, type: f32, kind: control, access: RW, owner: client, default: 0,
          range: [0, 100],
          bindings: { iec101: { ioa: 20, access: read_write } } }
      - { id: mon, type: f32, kind: measurement, access: R, owner: source, default: 3.5,
          source: { constant: { value: 3.5 } }, bindings: { iec101: { ioa: 30 } } }
devices:
  - { id: dev1, type: bench }
drivers:
  iec101_1:
    protocol: iec101
    bind: "/dev/ttyUSB-unused-in-unit-tests"
    devices: [dev1]
"#,
        )
        .unwrap();
        path
    }

    struct Harness {
        map: Arc<Iec101Map>,
        sim: SimulationHandle,
        dir: PathBuf,
        /// The FCB a well-behaved master would put on the *next* FCV=1 frame.
        /// The session only consumes a request whose FCB differs from the last
        /// one it accepted, so a fixture that keeps sending the same FCB gets
        /// its own reply replayed and never drains the queue.
        fcb: Cell<bool>,
    }

    impl Harness {
        fn new(name: &str) -> Self {
            let dir = temp_dir(name);
            let path = project(&dir);
            let model = Arc::new(Model::load(&path).expect("load"));
            let sim = SimulationHandle::new(model.clone()).expect("simulation");
            let map = Arc::new(model.iec101_map("iec101_1").expect("projection").clone());
            Self {
                map,
                sim,
                dir,
                fcb: Cell::new(true),
            }
        }

        /// Control byte of the next primary FCV=1 request, alternating FCB the
        /// way a real master does.
        fn master_c(&self, fc: u8) -> u8 {
            let fcb = self.fcb.get();
            self.fcb.set(!fcb);
            PRM | FCV | (u8::from(fcb) * FCB) | fc
        }

        fn state(&self) -> Arc<SimulationState> {
            self.sim.state()
        }

        /// A new session begins after a link reset, where the master restarts
        /// its FCB sequence too — so the fixture's alternator resets with it.
        fn session(&self) -> Session {
            self.fcb.set(true);
            Session::new(LINK, &self.map)
        }

        fn value(&self, variable: &str) -> Option<Value> {
            self.state()
                .value("dev1", variable)
                .map(|value| value.value)
        }

        /// Hand one command ASDU to the slave and drain the class-1 queue.
        fn ask(&self, session: &mut Session, asdu: &[u8]) -> Vec<Vec<u8>> {
            let replies = session.handle_frame(
                ft12::Frame::Variable {
                    c: self.master_c(FC_SEND_CONFIRM),
                    addr: LINK,
                    asdu: asdu.to_vec(),
                },
                &self.map,
                &self.state(),
            );
            assert_eq!(replies.len(), 1, "FC=3 answers exactly one link ACK");
            assert_eq!(
                ft12::parse(&replies[0]).unwrap().0,
                ft12::Frame::Fixed {
                    c: FC_RESP_ACK,
                    addr: LINK
                },
                "the first ACK carries no ACD yet"
            );
            self.drain(session)
        }

        fn drain(&self, session: &mut Session) -> Vec<Vec<u8>> {
            let mut out = Vec::new();
            while session.queued() > 0 {
                let replies = session.handle_frame(
                    ft12::Frame::Fixed {
                        c: self.master_c(FC_CLASS1),
                        addr: LINK,
                    },
                    &self.map,
                    &self.state(),
                );
                assert_eq!(replies.len(), 1, "every FC=10 poll answers one frame");
                match ft12::parse(&replies[0]).expect("a well-formed reply").0 {
                    ft12::Frame::Variable { asdu, .. } => out.push(asdu),
                    other => panic!("expected a data frame, got {other:?}"),
                }
            }
            out
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            self.sim.stop();
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    /// Build a 101 command ASDU: `[TI, VSQ=1, COT, OA=0, CA]` + IOA + element.
    fn cmd(ti: u8, cot: u8, ca: u8, ioa: u32, element: &[u8]) -> Vec<u8> {
        asdu101::assemble_monitored(ti, cot, ca, ioa, element)
    }

    /// `C_SE_NC_1` element: short float(4) + QOS(1). `cmd` lays the IOA down
    /// ahead of the element, so it must not be repeated here.
    fn setpoint(ioa: u32, value: f32) -> Vec<u8> {
        let mut element = value.to_le_bytes().to_vec();
        element.push(0x00);
        cmd(50, asdu104::COT_ACTIVATION, 1, ioa, &element)
    }

    /// `C_SC_NA_1` element: the single SCO byte.
    fn single(ioa: u32, sco: u8) -> Vec<u8> {
        cmd(45, asdu104::COT_ACTIVATION, 1, ioa, &[sco])
    }

    /// Station-total interrogation: the body is just the QOI.
    fn interrogate(ca: u8, qoi: u8) -> Vec<u8> {
        cmd(asdu104::TI_C_IC, asdu104::COT_ACTIVATION, ca, 0, &[qoi])
    }

    #[test]
    fn link_gate_filters_address_prm_and_fcb() {
        let h = Harness::new("gate");
        let state = h.state();
        let mut session = h.session();

        // A frame for another link address is ignored whatever it asks for.
        assert!(session
            .handle_frame(
                ft12::Frame::Fixed {
                    c: PRM | FC_LINK_STATUS,
                    addr: 7
                },
                &h.map,
                &state
            )
            .is_empty());

        // A frame without PRM is slave-shaped (our own echo) and is never answered.
        assert!(session
            .handle_frame(
                ft12::Frame::Fixed {
                    c: FC_LINK_STATUS,
                    addr: LINK
                },
                &h.map,
                &state
            )
            .is_empty());

        // FCV=0 polls do not consume FCB, so link status answers repeatedly.
        for _ in 0..3 {
            let replies = session.handle_frame(
                ft12::Frame::Fixed {
                    c: PRM | FC_LINK_STATUS,
                    addr: LINK,
                },
                &h.map,
                &state,
            );
            assert_eq!(replies.len(), 1);
            assert_eq!(
                ft12::parse(&replies[0]).unwrap().0,
                ft12::Frame::Fixed {
                    c: FC_RESP_STATUS,
                    addr: LINK
                }
            );
        }

        // A stale FCB with nothing cached is silent rather than inventive.
        let stale = session.handle_frame(
            ft12::Frame::Fixed {
                c: PRM | FCV | FC_CLASS1,
                addr: LINK,
            },
            &h.map,
            &state,
        );
        assert!(
            stale.is_empty(),
            "a replay with nothing cached stays silent"
        );

        // An accepted FCV=1 exchange flips the expectation, and retransmitting
        // the same FCB replays the cached reply verbatim.
        let first = session.handle_frame(
            ft12::Frame::Fixed {
                c: PRM | FCV | FCB | FC_CLASS1,
                addr: LINK,
            },
            &h.map,
            &state,
        );
        assert_eq!(first.len(), 1);
        let replay = session.handle_frame(
            ft12::Frame::Fixed {
                c: PRM | FCV | FCB | FC_CLASS1,
                addr: LINK,
            },
            &h.map,
            &state,
        );
        assert_eq!(replay, first, "a retransmission replays the cached frame");

        // An illegal RESET (FCV set) is refused before the gate, so it must not
        // churn the FCB expectation.
        let before = session.expected_fcb;
        assert!(session
            .handle_frame(
                ft12::Frame::Fixed {
                    c: PRM | FCV | FC_RESET_LINK,
                    addr: LINK
                },
                &h.map,
                &state
            )
            .is_empty());
        assert_eq!(session.expected_fcb, before);

        // An unsupported function code is refused, honestly, with FC=15.
        let replies = session.handle_frame(
            ft12::Frame::Fixed {
                c: PRM | 6,
                addr: LINK,
            },
            &h.map,
            &state,
        );
        assert_eq!(
            ft12::parse(&replies[0]).unwrap().0,
            ft12::Frame::Fixed {
                c: FC_RESP_NOT_IMPL,
                addr: LINK
            }
        );
    }

    #[test]
    fn reset_primes_the_link_but_keeps_queued_data() {
        let h = Harness::new("reset");
        let state = h.state();
        let mut session = h.session();
        let gi = interrogate(1, 20);
        assert!(!h.ask(&mut session, &gi).is_empty(), "GI queues a stream");
        // Refill the queue so the ACD assertion below is not vacuous.
        session.scan_changes(&h.map, &state, 9);
        assert!(session.queued() > 0);

        let replies = session.handle_frame(
            ft12::Frame::Fixed {
                c: PRM | FC_RESET_LINK,
                addr: LINK,
            },
            &h.map,
            &state,
        );
        assert_eq!(replies.len(), 1);
        let ft12::Frame::Fixed { c, .. } = ft12::parse(&replies[0]).unwrap().0 else {
            panic!("reset answers a fixed ACK");
        };
        assert_eq!(c & FC_MASK, FC_RESP_ACK);
        assert!(c & ACD != 0, "ACD must still report the queued data");
        assert!(
            session.queued() > 0,
            "a link reset is not an application reset"
        );
        assert!(session.expected_fcb, "reset primes FCB back to true");
    }

    #[test]
    fn general_interrogation_streams_data_in_order_with_boundaries() {
        let h = Harness::new("gi");
        let mut session = h.session();
        let gi = interrogate(1, 20);
        let stream = h.ask(&mut session, &gi);

        // ActCon, one ASDU per mapped point, ActTerm.
        assert_eq!(stream.len(), 5, "echo + 3 points + echo: {stream:?}");
        assert_eq!(stream[0][2] & 0x3F, asdu104::COT_ACTCON);
        assert_eq!(stream[4][2] & 0x3F, asdu104::COT_ACTTERM);
        let bodies = &stream[1..4];
        for body in bodies {
            assert_eq!(body[2] & 0x3F, asdu104::COT_INTERROGATED);
            assert_eq!(body[4], 1, "every ASDU carries its own CA");
        }
        // Emission order is (CA, TI, IOA): sw(1,10), sp(13,20), mon(13,30).
        assert_eq!(
            bodies
                .iter()
                .map(|body| (body[0], body[5]))
                .collect::<Vec<_>>(),
            vec![(1, 10), (13, 20), (13, 30)]
        );

        // A bad QOI is a one-event refusal, not a broken stream.
        let mut session = h.session();
        let bad_qoi = interrogate(1, 21);
        let refusals = h.ask(&mut session, &bad_qoi);
        assert_eq!(refusals.len(), 1);
        assert_eq!(refusals[0][2], asdu104::COT_ACTCON | asdu104::pn::NEG);

        // A deactivation confirms deactivation, and closes nothing.
        let mut session = h.session();
        let stop = cmd(asdu104::TI_C_IC, asdu104::COT_DEACT, 1, 0, &[20]);
        let echoes = h.ask(&mut session, &stop);
        assert_eq!(echoes[0][2] & 0x3F, asdu104::COT_DEACTCON);
    }

    #[test]
    fn control_writes_through_the_shared_path_and_respects_gates() {
        let h = Harness::new("control");
        let mut session = h.session();

        // C_SE_NC_1 (50) execute on IOA 20: 25.0 lands in the model.
        let echoes = h.ask(&mut session, &setpoint(20, 25.0));
        assert_eq!(echoes.len(), 1);
        assert_eq!(echoes[0][2] & 0x3F, asdu104::COT_ACTCON);
        assert_eq!(h.value("sp"), Some(Value::Float(25.0)));

        // A second in-range write over the same point proves the face keeps
        // accepting commands after a successful one (no stale selection state).
        let echoes = h.ask(&mut session, &setpoint(20, 40.0));
        assert_eq!(echoes[0][2] & 0x3F, asdu104::COT_ACTCON);
        assert_eq!(h.value("sp"), Some(Value::Float(40.0)));

        // A read-only point refuses even a well-formed command.
        let echoes = h.ask(&mut session, &setpoint(30, 1.0));
        assert_eq!(echoes[0][2], asdu104::COT_ACTCON | asdu104::pn::NEG);

        // An unmapped IOA refuses rather than inventing a point.
        let echoes = h.ask(&mut session, &setpoint(999, 1.0));
        assert_eq!(echoes[0][2], asdu104::COT_ACTCON | asdu104::pn::NEG);

        // A command shape that does not match the point's monitored type refuses:
        // a *well-formed* C_DC (46, DCS=on) still cannot drive a single-point IOA,
        // because C_DC pairs with M_DP and IOA 10 is M_SP.
        let echoes = h.ask(
            &mut session,
            &cmd(
                46,
                asdu104::COT_ACTIVATION,
                1,
                10,
                &[0x0A, 0x00, 0x00, 0x02],
            ),
        );
        assert_eq!(echoes[0][2], asdu104::COT_ACTCON | asdu104::pn::NEG);
    }

    #[test]
    fn select_before_execute_brackets_the_dialogue() {
        let h = Harness::new("select");
        let mut session = h.session();

        // Select (S/E bit set): confirms and writes nothing.
        let select = single(10, 0x81);
        let echoes = h.ask(&mut session, &select);
        assert_eq!(echoes.len(), 1, "select only confirms");
        assert_eq!(echoes[0][2] & 0x3F, asdu104::COT_ACTCON);
        assert_eq!(h.value("sw"), Some(Value::Bool(false)), "select is inert");

        // Execute after that select: ActCon *and* ActTerm.
        let execute = single(10, 0x01);
        let echoes = h.ask(&mut session, &execute);
        assert_eq!(
            echoes.iter().map(|e| e[2] & 0x3F).collect::<Vec<_>>(),
            vec![asdu104::COT_ACTCON, asdu104::COT_ACTTERM],
            "a completed selection closes the dialogue"
        );
        assert_eq!(h.value("sw"), Some(Value::Bool(true)));

        // Execute without a selection confirms but does not close.
        let mut session = h.session();
        let bare = single(10, 0x00);
        let echoes = h.ask(&mut session, &bare);
        assert_eq!(echoes.len(), 1);
        assert_eq!(h.value("sw"), Some(Value::Bool(false)));

        // A select made in one session does not unlock another: selection state
        // is per session, the twin of the 104 per-connection set.
        let mut fresh = h.session();
        let _ = h.ask(&mut fresh, &select);
        let mut other = h.session();
        let echoes = h.ask(&mut other, &execute);
        assert_eq!(
            echoes.len(),
            1,
            "an unselected execute must not emit ActTerm"
        );
    }

    #[test]
    fn foreign_cause_type_and_common_address_get_pseudo_confirmations() {
        let h = Harness::new("pseudo");
        let mut session = h.session();

        // A command with a stray cause: 45|NEG. The body is otherwise legal, so
        // the refusal is provably about the cause rather than the shape.
        let mut stray_body = 25.0f32.to_le_bytes().to_vec();
        stray_body.push(0x00);
        let stray = cmd(50, 12, 1, 20, &stray_body);
        let echoes = h.ask(&mut session, &stray);
        assert_eq!(echoes[0][2], PSEUDO_UNKNOWN_COT | asdu104::pn::NEG);

        // A body whose length does not fit its TI is refused rather than coerced.
        let malformed = cmd(50, asdu104::COT_ACTIVATION, 1, 20, &[0x00, 0x00]);
        let echoes = h.ask(&mut session, &malformed);
        assert_eq!(echoes[0][2], asdu104::COT_ACTCON | asdu104::pn::NEG);

        // A TI this slave does not implement at all: 44|NEG.
        let echoes = h.ask(
            &mut session,
            &cmd(99, asdu104::COT_ACTIVATION, 1, 20, &[0, 0, 0]),
        );
        assert_eq!(echoes[0][2], PSEUDO_UNKNOWN_TYPE | asdu104::pn::NEG);

        // A common address outside this projection: 46|NEG, and nothing is read.
        let foreign = interrogate(6, 20);
        let echoes = h.ask(&mut session, &foreign);
        assert_eq!(echoes[0][2], PSEUDO_UNKNOWN_CA | asdu104::pn::NEG);
        assert_eq!(echoes[0][4], 6, "the refusal echoes the CA it refused");
    }

    #[test]
    fn clock_sync_is_echoed_and_structural_errors_are_dropped() {
        let h = Harness::new("clock");
        let state = h.state();
        let mut session = h.session();

        let stamp: [u8; 7] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77];
        let sync = cmd(asdu104::TI_C_CS, asdu104::COT_ACTIVATION, 1, 0, &stamp);
        let echoes = h.ask(&mut session, &sync);
        assert_eq!(echoes.len(), 1);
        assert_eq!(echoes[0][2] & 0x3F, asdu104::COT_ACTCON);
        // Head(5) + IOA(3) come before the tag.
        assert_eq!(
            &echoes[0][8..],
            &stamp[..],
            "the CP56 tag is echoed verbatim"
        );

        // Clock sync on a non-zero IOA answers the unknown-IOA pseudo cause.
        let wrong_ioa = cmd(asdu104::TI_C_CS, asdu104::COT_ACTIVATION, 1, 5, &stamp);
        let echoes = h.ask(&mut session, &wrong_ioa);
        assert_eq!(echoes[0][2], 47 | asdu104::pn::NEG);

        // A frame shorter than head + one IOA cannot be peeled: the link ACK has
        // already gone out and nothing is queued, and nothing panics.
        let mut session = h.session();
        let replies = session.handle_frame(
            ft12::Frame::Variable {
                c: PRM | FCV | FCB | FC_SEND_CONFIRM,
                addr: LINK,
                asdu: vec![0x01, 0x01, 0x06],
            },
            &h.map,
            &state,
        );
        assert_eq!(replies.len(), 1, "still exactly the link ACK");
        assert_eq!(session.queued(), 0);
    }

    #[test]
    fn change_scan_reports_only_moves_and_resets_on_a_new_version() {
        let h = Harness::new("scan");
        let state = h.state();
        let map = h.map.clone();
        let mut session = h.session();

        // First scan: nothing has been reported, so every mapped point is queued.
        assert_eq!(session.scan_changes(&map, &state, 1), 3);
        assert_eq!(session.queued(), 3);
        assert_eq!(
            session.scan_changes(&map, &state, 1),
            0,
            "a quiet scan queues nothing"
        );

        // Drain, then move one value through the unified path: only that point is
        // announced, with COT=3.
        let drained = h.drain(&mut session);
        assert_eq!(drained.len(), 3);
        // `mon` is source-owned so an outside write is refused; the moved value
        // is a client point, and the diff scan does not care who wrote it.
        h.sim
            .state()
            .write("dev1", "sp", Value::Float(7.25), WriteSource::Protocol)
            .expect("protocol may write the client point");
        assert_eq!(session.scan_changes(&map, &state, 1), 1);
        let replies = session.handle_frame(
            ft12::Frame::Fixed {
                c: h.master_c(FC_CLASS1),
                addr: LINK,
            },
            &map,
            &state,
        );
        let ft12::Frame::Variable { asdu, .. } = ft12::parse(&replies[0]).unwrap().0 else {
            panic!("a queued event is a variable frame");
        };
        assert_eq!(asdu[0], 13, "M_ME_NC_1");
        assert_eq!(asdu[2] & 0x3F, asdu104::COT_SPONTANEOUS);
        assert_eq!(asdu[5], 20, "IOA of the point that moved");
        assert_eq!(
            f32::from_le_bytes(asdu[8..12].try_into().unwrap()),
            7.25,
            "the event carries the new value"
        );

        // A GI re-reads the current values but must not then re-announce them:
        // the master already holds what the stream told it.
        h.drain(&mut session);
        assert_eq!(session.scan_changes(&map, &state, 1), 0);

        // A new model version means addresses may have been recycled, so the diff
        // memory is dropped and everything is re-announced.
        assert_eq!(session.scan_changes(&map, &state, 2), 3);
    }

    #[test]
    fn queue_overflow_evicts_events_before_gi_boundaries() {
        let map = Harness::new("overflow").map.clone();
        let mut session = Session::with_capacity(LINK, &map, 3);
        for ioa in 0..5u32 {
            session.push_capped(vec![1, 1, 3, 0, 1, ioa as u8, 0, 0, 1], QueueKind::Event);
        }
        assert_eq!(session.queued(), 3);
        assert_eq!(session.dropped, 2);
        assert_eq!(session.dropped_boundary, 0);

        // With only boundary markers left the oldest boundary gives way, and the
        // separate counter records that a dialogue broke.
        let mut session = Session::with_capacity(LINK, &map, 2);
        for byte in 1..=3u8 {
            session.push_capped(vec![byte], QueueKind::Boundary);
        }
        assert_eq!(session.queued(), 2);
        assert_eq!(session.dropped_boundary, 1);
        assert_eq!(session.dropped, 0, "no event was involved");
    }
}
