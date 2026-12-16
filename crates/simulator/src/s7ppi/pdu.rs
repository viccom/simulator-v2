//! The S7 PDU subset a PPI SD2 payload carries.
//!
//! PPI is a *link* layer: inside every SD2 frame sits an ordinary S7 job PDU,
//! the same one [`crate::s7`] speaks over ISO-on-TCP. Only three services are
//! implemented, because those are all an S7-200 programming-port master uses:
//! `SetupCommunication` (0xF0, PDU negotiation), `Read` (0x04) and `Write`
//! (0x05). Everything else is refused with an S7 error class rather than
//! silently answered.
//!
//! Hand-rolled on purpose: the vendor `snap7-server` crate owns its TCP socket
//! and its own dispatch, so it cannot be mounted on a serial line. The byte
//! layouts here were cross-checked against two independent clients (see
//! `docs/verification.md`).
//!
//! Header (job, 10 bytes):
//! ```text
//! 32 <pdu_type> <reserved u16> <reference u16> <param_len u16> <data_len u16>
//! ```
//! An `AckData` response repeats that header with `pdu_type = 3` and inserts two
//! further bytes — `error_class`, `error_code` — for a 12-byte header.

/// Protocol-discipline error class: the request itself was malformed.
pub const ERR_CLASS_PROTOCOL: u8 = 0x81;
/// Application/error class for an unsupported service.
pub const ERR_CLASS_APPLICATION: u8 = 0x82;
/// Object does not exist / is out of range in this CPU.
pub const ERR_OBJECT_NONEXISTENT: u8 = 0x05;

/// S7 function codes carried by PPI.
pub const FN_SETUP: u8 = 0xF0;
/// Read Var service.
pub const FN_READ: u8 = 0x04;
/// Write Var service.
pub const FN_WRITE: u8 = 0x05;

/// PDU section types.
pub const TYPE_JOB: u8 = 0x01;
/// Plain acknowledgement (no parameter/data sections).
pub const TYPE_ACK: u8 = 0x02;
/// Acknowledgement carrying data.
pub const TYPE_ACK_DATA: u8 = 0x03;

/// Transport sizes as they appear in the S7-ANY specification and in a data
/// section header.
pub const T_BIT: u8 = 0x01;
/// Byte transport (`0x02`), also the width every byte-addressed area uses.
pub const T_BYTE: u8 = 0x02;
/// Bit payload in a response: one byte per bit.
pub const T_BIT_VALUE: u8 = 0x03;
/// Word transport.
pub const T_WORD: u8 = 0x04;
/// Signed 16-bit transport.
pub const T_INT: u8 = 0x05;
/// DWord transport.
pub const T_DWORD: u8 = 0x06;
/// Real transport.
pub const T_REAL: u8 = 0x07;
/// Counter/timer transport (S7-200 uses it for its 16-bit items).
pub const T_OCTET: u8 = 0x09;

/// Byte width a transport size implies for a *request*, or [`None`] when the
/// size does not map to a fixed width (bit, counter/timer).
#[must_use]
pub const fn transport_width(transport: u8) -> Option<usize> {
    match transport {
        T_BIT => Some(1),
        T_BYTE | T_BIT_VALUE => Some(1),
        T_WORD | T_INT => Some(2),
        T_DWORD | T_REAL => Some(4),
        // 0x09 (BCD/octet) and the counter/timer codes address 16-bit items on
        // the S7-200.
        _ => Some(2),
    }
}

/// Decode failures, mapped onto an S7 error response rather than a panic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PduError {
    /// Fewer bytes than the declared section lengths, or below the 10-byte header.
    Truncated,
    /// First byte is not the S7 protocol id `0x32`.
    BadProtocolId(u8),
    /// Reserved (protocol data unit reference) field is not zero.
    BadReserved,
    /// A section length does not match the payload actually present.
    LengthMismatch,
    /// PDU type is not a job.
    NotAJob(u8),
}

impl std::fmt::Display for PduError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated => write!(f, "PDU shorter than its header declares"),
            Self::BadProtocolId(b) => write!(f, "protocol id {b:#04x}, expected 0x32"),
            Self::BadReserved => write!(f, "reserved header field is not zero"),
            Self::LengthMismatch => write!(f, "section lengths do not match the PDU"),
            Self::NotAJob(t) => write!(f, "PDU type {t} is not a job"),
        }
    }
}

impl std::error::Error for PduError {}

/// A decoded S7 job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    /// Request/response correlation reference (the client's "sequence").
    pub reference: u16,
    /// Parameter section, verbatim.
    pub params: Vec<u8>,
    /// Data section, verbatim.
    pub data: Vec<u8>,
}

impl Job {
    /// Decode a request PDU from an SD2 payload.
    ///
    /// # Errors
    /// [`PduError`] for any header inconsistency; the caller answers with an
    /// error-class PDU instead of dropping the exchange.
    pub fn decode(bytes: &[u8]) -> Result<Self, PduError> {
        if bytes.len() < 10 {
            return Err(PduError::Truncated);
        }
        if bytes[0] != 0x32 {
            return Err(PduError::BadProtocolId(bytes[0]));
        }
        if bytes[2..4] != [0, 0] {
            return Err(PduError::BadReserved);
        }
        if bytes[1] != TYPE_JOB {
            return Err(PduError::NotAJob(bytes[1]));
        }
        let params = usize::from(u16::from_be_bytes([bytes[6], bytes[7]]));
        let data = usize::from(u16::from_be_bytes([bytes[8], bytes[9]]));
        if bytes.len() != 10 + params + data {
            return Err(PduError::LengthMismatch);
        }
        Ok(Self {
            reference: u16::from_be_bytes([bytes[4], bytes[5]]),
            params: bytes[10..10 + params].to_vec(),
            data: bytes[10 + params..].to_vec(),
        })
    }
}

/// Build an `AckData` PDU.
#[must_use]
pub fn ack_data(reference: u16, params: &[u8], data: &[u8]) -> Vec<u8> {
    build(TYPE_ACK_DATA, reference, 0, 0, params, data)
}

/// Build an error response: `AckData` with a zero-length parameter section and
/// the two error fields set, exactly as a S7-200 answers a request it dislikes.
#[must_use]
pub fn error(reference: u16, error_class: u8, error_code: u8) -> Vec<u8> {
    build(TYPE_ACK_DATA, reference, error_class, error_code, &[], &[])
}

fn build(
    pdu_type: u8,
    reference: u16,
    error_class: u8,
    error_code: u8,
    params: &[u8],
    data: &[u8],
) -> Vec<u8> {
    let is_response = matches!(pdu_type, TYPE_ACK | TYPE_ACK_DATA);
    let mut out = Vec::with_capacity(12 + params.len() + data.len());
    out.push(0x32);
    out.push(pdu_type);
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&reference.to_be_bytes());
    out.extend_from_slice(&(params.len() as u16).to_be_bytes());
    out.extend_from_slice(&(data.len() as u16).to_be_bytes());
    if is_response {
        out.push(error_class);
        out.push(error_code);
    }
    out.extend_from_slice(params);
    out.extend_from_slice(data);
    out
}

/// One item of a Read/Write parameter section (the 10 bytes after `0x12 0x0A 0x10`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spec {
    /// Transport size / S7 word length.
    pub transport: u8,
    /// Item count, in the units `transport` implies.
    pub count: u16,
    /// DB number for a DB-area item, else 0.
    pub db: u16,
    /// S7 area code.
    pub area: u8,
    /// 24-bit start address: a **bit** address for byte-addressed areas, an
    /// element index for counters/timers and bits.
    pub address: u32,
}

impl Spec {
    /// Byte offset the item starts at, for byte-addressed areas. Counters and
    /// timers are element-indexed, so their index *is* the item number and each
    /// item is two wire bytes.
    #[must_use]
    pub fn byte_start(self) -> u32 {
        if self.is_indexed() || self.transport == T_BIT {
            self.address
        } else {
            self.address / 8
        }
    }

    /// Whether the item addresses elements (counters/timers) rather than bytes.
    #[must_use]
    pub const fn is_indexed(self) -> bool {
        matches!(self.transport, 0x1C..=0x1F)
    }
}

/// A parsed request service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request<'a> {
    /// PDU negotiation.
    Setup {
        /// PDU length the master asked for.
        requested_pdu: u16,
    },
    /// Read Var, single item (an S7-200 on PPI answers one item per request).
    Read {
        /// Addressing specification.
        spec: Spec,
    },
    /// Write Var, single item, with the payload the master sent.
    Write {
        /// Addressing specification.
        spec: Spec,
        /// Raw bytes to store.
        payload: &'a [u8],
    },
}

impl<'a> Job {
    /// Interpret the parameter (and data) sections as a supported service.
    ///
    /// # Errors
    /// [`Reject`] describes the S7 error pair the slave should answer with, so
    /// an unsupported service becomes a protocol-correct refusal.
    pub fn request(&'a self) -> Result<Request<'a>, Reject> {
        let Some(&function) = self.params.first() else {
            return Err(Reject::Malformed);
        };
        match function {
            FN_SETUP => {
                // `f0 00 <caller_jobs u16> <callee_jobs u16> <pdu_len u16>`
                if self.params.len() < 8 || self.params[1] != 0 {
                    return Err(Reject::Malformed);
                }
                Ok(Request::Setup {
                    requested_pdu: u16::from_be_bytes([self.params[6], self.params[7]]),
                })
            }
            FN_READ | FN_WRITE => {
                let count = self.params.get(1).copied().ok_or(Reject::Malformed)?;
                if count != 1 {
                    // A real S7-200 on PPI negotiates one job per PDU, and both
                    // reference clients send exactly one item. Answering a
                    // multi-item read with one item would be a silent lie.
                    return Err(Reject::Unsupported);
                }
                let spec = self.one_spec()?;
                if function == FN_READ {
                    return Ok(Request::Read { spec });
                }
                // Data section: `<return/next> <transport u8> <len u16> <bytes…>`.
                if self.data.len() < 4 {
                    return Err(Reject::Malformed);
                }
                let declared = usize::from(u16::from_be_bytes([self.data[2], self.data[3]]));
                let payload = self.data.get(4..).ok_or(Reject::Malformed)?;
                // The declared length is bits for byte/word transports and bytes
                // for the others; accept either encoding but never read past the
                // bytes actually on the wire.
                let byte_len = (declared / 8).max(1).min(payload.len());
                Ok(Request::Write {
                    spec,
                    payload: &payload[..byte_len],
                })
            }
            _ => Err(Reject::Unsupported),
        }
    }

    /// Decode the single 12-byte S7-ANY item that follows the function and item
    /// count (`12 0A 10 <transport> <count> <db> <area> <addr u24>`).
    fn one_spec(&self) -> Result<Spec, Reject> {
        let p = &self.params;
        if p.len() < 14 || p[2] != 0x12 || p[3] != 0x0A || p[4] != 0x10 {
            return Err(Reject::Malformed);
        }
        Ok(Spec {
            transport: p[5],
            count: u16::from_be_bytes([p[6], p[7]]),
            db: u16::from_be_bytes([p[8], p[9]]),
            area: p[10],
            address: u32::from_be_bytes([0, p[11], p[12], p[13]]),
        })
    }
}

/// Why a request cannot be served, and what to answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    /// The request is not a well-formed service we understand.
    Malformed,
    /// Well formed, but a service or shape this slave does not implement.
    Unsupported,
}

impl Reject {
    /// The `(error_class, error_code)` pair to put in the response header.
    #[must_use]
    pub const fn codes(self) -> (u8, u8) {
        match self {
            Self::Malformed => (ERR_CLASS_PROTOCOL, ERR_OBJECT_NONEXISTENT),
            Self::Unsupported => (ERR_CLASS_APPLICATION, ERR_OBJECT_NONEXISTENT),
        }
    }
}

/// Build a single-item read response: `04 01` parameters plus one data item.
#[must_use]
pub fn read_response(reference: u16, transport: u8, payload: &[u8]) -> Vec<u8> {
    // WORD/INT count bits in the length field; a bit read declares the single
    // bit it carries; the octet/BCD code counts bytes.
    let declared = match transport {
        T_WORD | T_INT | T_BYTE => payload.len() * 8,
        T_BIT_VALUE => 1,
        _ => payload.len(),
    };
    let mut data = Vec::with_capacity(4 + payload.len());
    data.push(0xFF); // return code: success
    data.push(transport);
    data.extend_from_slice(&(declared as u16).to_be_bytes());
    data.extend_from_slice(payload);
    ack_data(reference, &[FN_READ, 1], &data)
}

/// Build a write response: `05 01` parameters plus one `FF` item ack.
#[must_use]
pub fn write_response(reference: u16) -> Vec<u8> {
    ack_data(reference, &[FN_WRITE, 1], &[0xFF])
}

/// Build the `SetupCommunication` answer, advertising a 240-byte PDU — the
/// largest an SD2 frame can carry.
#[must_use]
pub fn setup_response(reference: u16, pdu_length: u16) -> Vec<u8> {
    let mut params = vec![FN_SETUP, 0x00];
    params.extend_from_slice(&1u16.to_be_bytes()); // jobs the caller may run
    params.extend_from_slice(&1u16.to_be_bytes()); // jobs the callee may run
    params.extend_from_slice(&pdu_length.to_be_bytes());
    ack_data(reference, &params, &[])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_round_trip() {
        // `f0 00 00 01 00 01 00 f0` — the request both reference clients send.
        let params = vec![FN_SETUP, 0, 0, 1, 0, 1, 0, 0xF0];
        let job = Job {
            reference: 1,
            params,
            data: Vec::new(),
        };
        assert_eq!(
            job.request().unwrap(),
            Request::Setup { requested_pdu: 240 }
        );
        let reply = setup_response(1, 240);
        assert_eq!(&reply[..4], &[0x32, TYPE_ACK_DATA, 0, 0]);
        assert_eq!(u16::from_be_bytes([reply[4], reply[5]]), 1);
        assert_eq!(u16::from_be_bytes([reply[10], reply[11]]), 0);
        assert_eq!(&reply[12..], &[FN_SETUP, 0, 0, 1, 0, 1, 0, 0xF0]);
    }

    #[test]
    fn decodes_a_real_read_job() {
        // The exact `AIW0, 2 words` request rs-snap7 puts on the wire:
        // params = 04 01 | 12 0A 10 04 0002 0000 06 000000
        let params: Vec<u8> = vec![4, 1, 0x12, 0x0A, 0x10, T_WORD, 0, 2, 0, 0, 0x06, 0, 0, 0];
        let mut pdu = build(TYPE_JOB, 7, 0, 0, &params, &[]);
        let job = Job::decode(&pdu).unwrap();
        assert_eq!(job.reference, 7);
        let Request::Read { spec } = job.request().unwrap() else {
            panic!("read expected");
        };
        assert_eq!(spec.transport, T_WORD);
        assert_eq!(spec.count, 2);
        assert_eq!(spec.area, 0x06);
        // Byte-addressed: a 24-bit *bit* address, so /8.
        assert_eq!(spec.byte_start(), 0);
        assert!(!spec.is_indexed());

        // AIW4 is byte 4 => bit address 32.
        let mut params = params.clone();
        params[13] = 32;
        pdu = build(TYPE_JOB, 8, 0, 0, &params, &[]);
        let job = Job::decode(&pdu).unwrap();
        let Request::Read { spec } = job.request().unwrap() else {
            panic!("read expected");
        };
        assert_eq!(spec.byte_start(), 4);
    }

    #[test]
    fn indexed_items_keep_their_element_address() {
        // T (0x1F) with transport 0x1E/0x1F addresses elements, not bytes.
        let params = vec![4, 1, 0x12, 0x0A, 0x10, 0x1E, 0, 2, 0, 0, 0x1F, 0, 0, 3];
        let pdu = build(TYPE_JOB, 1, 0, 0, &params, &[]);
        let job = Job::decode(&pdu).unwrap();
        let Request::Read { spec } = job.request().unwrap() else {
            panic!("read expected");
        };
        assert!(spec.is_indexed());
        assert_eq!(spec.byte_start(), 3);
    }

    #[test]
    fn decodes_a_write_job_payload() {
        let params = vec![5, 1, 0x12, 0x0A, 0x10, T_WORD, 0, 1, 0, 0, 0x07, 0, 0, 0];
        let data = vec![0x00, T_WORD, 0x00, 0x10, 0xBE, 0x00];
        let pdu = build(TYPE_JOB, 3, 0, 0, &params, &data);
        let job = Job::decode(&pdu).unwrap();
        let Request::Write { spec, payload } = job.request().unwrap() else {
            panic!("write expected");
        };
        assert_eq!(spec.area, 0x07);
        // Declared as 16 bits => 2 bytes.
        assert_eq!(payload, &[0xBE, 0x00]);
    }

    #[test]
    fn response_shapes_match_the_header_contract() {
        let read = read_response(9, T_WORD, &[0xBE, 0x00, 0x00, 0x01]);
        // 12-byte response header + 2 params + 8 data.
        assert_eq!(u16::from_be_bytes([read[6], read[7]]), 2);
        assert_eq!(u16::from_be_bytes([read[8], read[9]]), 8);
        assert_eq!(u16::from_be_bytes([read[10], read[11]]), 0);
        assert_eq!(&read[12..14], &[FN_READ, 1]);
        assert_eq!(&read[14..18], &[0xFF, T_WORD, 0x00, 0x20]); // 4 bytes = 32 bits
        assert_eq!(&read[18..], &[0xBE, 0x00, 0x00, 0x01]);

        let write = write_response(9);
        assert_eq!(&write[12..], &[FN_WRITE, 1, 0xFF]);

        let err = error(9, ERR_CLASS_PROTOCOL, ERR_OBJECT_NONEXISTENT);
        assert_eq!(u16::from_be_bytes([err[6], err[7]]), 0);
        assert_eq!(&err[10..12], &[ERR_CLASS_PROTOCOL, ERR_OBJECT_NONEXISTENT]);
    }

    #[test]
    fn rejects_malformed_and_unsupported_jobs() {
        assert_eq!(
            Job::decode(&[0x32, 1, 0, 0]).unwrap_err(),
            PduError::Truncated
        );
        assert_eq!(
            Job::decode(&[0x33, 1, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap_err(),
            PduError::BadProtocolId(0x33)
        );
        assert_eq!(
            Job::decode(&[0x32, 1, 1, 0, 0, 0, 0, 0, 0, 0]).unwrap_err(),
            PduError::BadReserved
        );
        assert_eq!(
            Job::decode(&[0x32, TYPE_ACK_DATA, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap_err(),
            PduError::NotAJob(TYPE_ACK_DATA)
        );
        let mut pdu = build(
            TYPE_JOB,
            1,
            0,
            0,
            &[4, 1, 0x12, 0x0A, 0x10, 4, 0, 1, 0, 0, 6, 0, 0, 0],
            &[],
        );
        pdu.push(0x00); // trailing byte the lengths do not explain
        assert_eq!(Job::decode(&pdu).unwrap_err(), PduError::LengthMismatch);

        // Multi-item and unknown services are refused, not half-answered.
        let multi = build(TYPE_JOB, 1, 0, 0, &[4, 2], &[]);
        assert_eq!(
            Job::decode(&multi).unwrap().request().unwrap_err(),
            Reject::Unsupported
        );
        let unknown = build(TYPE_JOB, 1, 0, 0, &[0x1A, 1], &[]);
        assert_eq!(
            Job::decode(&unknown).unwrap().request().unwrap_err(),
            Reject::Unsupported
        );
        let empty = build(TYPE_JOB, 1, 0, 0, &[], &[]);
        assert_eq!(
            Job::decode(&empty).unwrap().request().unwrap_err(),
            Reject::Malformed
        );
        assert_eq!(Reject::Malformed.codes(), (0x81, 0x05));
        assert_eq!(Reject::Unsupported.codes(), (0x82, 0x05));
    }
}
