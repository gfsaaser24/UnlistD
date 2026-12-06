//! The frame every Cast message travels in: a four-byte big-endian length,
//! then a `CastMessage` protocol buffer.
//!
//! The schema is Chromium's `cast_channel.proto`. Only seven of its fields
//! carry anything a sender uses, so it is written and read by hand here
//! rather than through a protobuf crate and a build step.

use thiserror::Error;

/// The largest message body a Cast device sends or accepts, the four length
/// bytes excluded.
pub const MAX_MESSAGE: usize = 64 * 1024;

/// What a message carries: JSON for every namespace this crate speaks, bytes
/// for device authentication, which it does not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Payload {
    Text(String),
    Binary(Vec<u8>),
}

/// One message on a Cast channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CastMessage {
    /// Who sent it: `sender-0` for this app, `receiver-0` for the device, or
    /// the transport id of an application running on it.
    pub source: String,
    pub destination: String,
    /// The `urn:x-cast:` namespace the payload belongs to.
    pub namespace: String,
    pub payload: Payload,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum WireError {
    #[error("message of {0} bytes is larger than a cast device allows")]
    TooLarge(usize),
    #[error("message ends in the middle of a field")]
    Truncated,
    #[error("message field {0} has wire type {1}, which no field of a cast message uses")]
    BadWireType(u64, u64),
    #[error("message has no {0}")]
    Missing(&'static str),
    #[error("message text is not UTF-8")]
    NotUtf8,
}

// Field numbers of `CastMessage`.
const PROTOCOL_VERSION: u64 = 1;
const SOURCE_ID: u64 = 2;
const DESTINATION_ID: u64 = 3;
const NAMESPACE: u64 = 4;
const PAYLOAD_TYPE: u64 = 5;
const PAYLOAD_UTF8: u64 = 6;
const PAYLOAD_BINARY: u64 = 7;

// Protobuf wire types.
const VARINT: u64 = 0;
const FIXED64: u64 = 1;
const LENGTH_DELIMITED: u64 = 2;
const FIXED32: u64 = 5;

/// `CASTV2_1_0`, the version every sender writes.
const CASTV2_1_0: u64 = 0;
const STRING: u64 = 0;
const BINARY: u64 = 1;

impl CastMessage {
    /// A JSON message, the kind every namespace here uses.
    pub fn text(source: &str, destination: &str, namespace: &str, json: String) -> Self {
        Self {
            source: source.to_owned(),
            destination: destination.to_owned(),
            namespace: namespace.to_owned(),
            payload: Payload::Text(json),
        }
    }

    /// The message with its length in front, ready to write to the channel.
    pub fn to_frame(&self) -> Result<Vec<u8>, WireError> {
        let mut body = Vec::with_capacity(64 + self.payload_len());
        put_varint_field(&mut body, PROTOCOL_VERSION, CASTV2_1_0);
        put_bytes_field(&mut body, SOURCE_ID, self.source.as_bytes());
        put_bytes_field(&mut body, DESTINATION_ID, self.destination.as_bytes());
        put_bytes_field(&mut body, NAMESPACE, self.namespace.as_bytes());
        match &self.payload {
            Payload::Text(text) => {
                put_varint_field(&mut body, PAYLOAD_TYPE, STRING);
                put_bytes_field(&mut body, PAYLOAD_UTF8, text.as_bytes());
            }
            Payload::Binary(bytes) => {
                put_varint_field(&mut body, PAYLOAD_TYPE, BINARY);
                put_bytes_field(&mut body, PAYLOAD_BINARY, bytes);
            }
        }
        let length = u32::try_from(body.len())
            .ok()
            .filter(|length| *length as usize <= MAX_MESSAGE)
            .ok_or(WireError::TooLarge(body.len()))?;
        let mut frame = Vec::with_capacity(4 + body.len());
        frame.extend_from_slice(&length.to_be_bytes());
        frame.extend_from_slice(&body);
        Ok(frame)
    }

    /// Reads a message body, the bytes after its four-byte length.
    pub fn from_body(body: &[u8]) -> Result<Self, WireError> {
        let mut reader = Reader { rest: body };
        let mut source = None;
        let mut destination = None;
        let mut namespace = None;
        let mut payload_type = STRING;
        let mut text = None;
        let mut binary = None;
        while !reader.rest.is_empty() {
            let key = reader.varint()?;
            let (field, wire_type) = (key >> 3, key & 7);
            match (field, wire_type) {
                (PAYLOAD_TYPE, VARINT) => payload_type = reader.varint()?,
                (SOURCE_ID, LENGTH_DELIMITED) => source = Some(reader.text()?),
                (DESTINATION_ID, LENGTH_DELIMITED) => destination = Some(reader.text()?),
                (NAMESPACE, LENGTH_DELIMITED) => namespace = Some(reader.text()?),
                (PAYLOAD_UTF8, LENGTH_DELIMITED) => text = Some(reader.text()?),
                (PAYLOAD_BINARY, LENGTH_DELIMITED) => binary = Some(reader.bytes()?.to_vec()),
                // The protocol version, and the chunking fields newer
                // receivers may add, say nothing this crate acts on.
                (_, VARINT) => {
                    reader.varint()?;
                }
                (_, LENGTH_DELIMITED) => {
                    reader.bytes()?;
                }
                (_, FIXED64) => reader.skip(8)?,
                (_, FIXED32) => reader.skip(4)?,
                (field, other) => return Err(WireError::BadWireType(field, other)),
            }
        }
        let payload = if payload_type == BINARY {
            Payload::Binary(binary.ok_or(WireError::Missing("binary payload"))?)
        } else {
            Payload::Text(text.ok_or(WireError::Missing("text payload"))?)
        };
        Ok(Self {
            source: source.ok_or(WireError::Missing("source"))?,
            destination: destination.ok_or(WireError::Missing("destination"))?,
            namespace: namespace.ok_or(WireError::Missing("namespace"))?,
            payload,
        })
    }

    fn payload_len(&self) -> usize {
        match &self.payload {
            Payload::Text(text) => text.len(),
            Payload::Binary(bytes) => bytes.len(),
        }
    }
}

/// The body length a frame header announces, or why it cannot be read.
pub fn body_length(header: [u8; 4]) -> Result<usize, WireError> {
    let length = u32::from_be_bytes(header) as usize;
    if length > MAX_MESSAGE {
        return Err(WireError::TooLarge(length));
    }
    Ok(length)
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn put_varint_field(out: &mut Vec<u8>, field: u64, value: u64) {
    put_varint(out, (field << 3) | VARINT);
    put_varint(out, value);
}

fn put_bytes_field(out: &mut Vec<u8>, field: u64, bytes: &[u8]) {
    put_varint(out, (field << 3) | LENGTH_DELIMITED);
    put_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn varint(&mut self) -> Result<u64, WireError> {
        let mut value = 0u64;
        for (index, byte) in self.rest.iter().enumerate().take(10) {
            value |= u64::from(byte & 0x7f) << (7 * index);
            if byte & 0x80 == 0 {
                self.rest = &self.rest[index + 1..];
                return Ok(value);
            }
        }
        Err(WireError::Truncated)
    }

    fn bytes(&mut self) -> Result<&'a [u8], WireError> {
        let length = usize::try_from(self.varint()?).map_err(|_| WireError::Truncated)?;
        if length > self.rest.len() {
            return Err(WireError::Truncated);
        }
        let (bytes, rest) = self.rest.split_at(length);
        self.rest = rest;
        Ok(bytes)
    }

    fn text(&mut self) -> Result<String, WireError> {
        let bytes = self.bytes()?;
        String::from_utf8(bytes.to_vec()).map_err(|_| WireError::NotUtf8)
    }

    fn skip(&mut self, length: usize) -> Result<(), WireError> {
        if length > self.rest.len() {
            return Err(WireError::Truncated);
        }
        self.rest = &self.rest[length..];
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ping() -> CastMessage {
        CastMessage::text(
            "sender-0",
            "receiver-0",
            "urn:x-cast:com.google.cast.tp.heartbeat",
            r#"{"type":"PING"}"#.to_owned(),
        )
    }

    #[test]
    fn a_frame_starts_with_the_big_endian_length_of_its_body() {
        let frame = ping().to_frame().unwrap();

        let length = u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;

        assert_eq!(length, frame.len() - 4);
    }

    #[test]
    fn a_text_message_is_encoded_as_the_cast_channel_proto_lays_it_out() {
        let message = CastMessage::text("s", "d", "n", "{}".to_owned());

        let frame = message.to_frame().unwrap();

        // version 0, source "s", destination "d", namespace "n", STRING, "{}"
        let body = [
            0x08, 0x00, 0x12, 0x01, b's', 0x1a, 0x01, b'd', 0x22, 0x01, b'n', 0x28, 0x00, 0x32, 0x02,
            b'{', b'}',
        ];
        assert_eq!(&frame[4..], &body);
    }

    #[test]
    fn a_message_reads_back_as_it_was_written() {
        let message = ping();
        let frame = message.to_frame().unwrap();

        let read = CastMessage::from_body(&frame[4..]).unwrap();

        assert_eq!(read, message);
    }

    #[test]
    fn a_binary_message_reads_back_as_it_was_written() {
        let message = CastMessage {
            payload: Payload::Binary(vec![0, 159, 255]),
            ..ping()
        };
        let frame = message.to_frame().unwrap();

        let read = CastMessage::from_body(&frame[4..]).unwrap();

        assert_eq!(read, message);
    }

    #[test]
    fn a_payload_longer_than_127_bytes_has_a_two_byte_length() {
        let json = format!(r#"{{"type":"LOAD","title":"{}"}}"#, "x".repeat(300));
        let message = CastMessage::text("sender-0", "web-5", "urn:x-cast:com.google.cast.media", json);
        let frame = message.to_frame().unwrap();

        let read = CastMessage::from_body(&frame[4..]).unwrap();

        assert_eq!(read, message);
    }

    #[test]
    fn unknown_fields_of_every_wire_type_are_skipped() {
        let mut body = ping().to_frame().unwrap()[4..].to_vec();
        body.extend_from_slice(&[0x40, 0x01]); // field 8, varint: `continued`
        body.extend_from_slice(&[0x49, 1, 2, 3, 4, 5, 6, 7, 8]); // field 9, fixed64
        body.extend_from_slice(&[0x55, 1, 2, 3, 4]); // field 10, fixed32
        body.extend_from_slice(&[0x5a, 0x02, b'h', b'i']); // field 11, bytes

        let read = CastMessage::from_body(&body).unwrap();

        assert_eq!(read, ping());
    }

    #[test]
    fn a_body_cut_inside_a_field_is_truncated() {
        let frame = ping().to_frame().unwrap();

        let read = CastMessage::from_body(&frame[4..frame.len() - 3]);

        assert_eq!(read, Err(WireError::Truncated));
    }

    #[test]
    fn a_message_without_a_namespace_is_refused() {
        let body = [0x08, 0x00, 0x12, 0x01, b's', 0x1a, 0x01, b'd', 0x28, 0x00, 0x32, 0x00];

        let read = CastMessage::from_body(&body);

        assert_eq!(read, Err(WireError::Missing("namespace")));
    }

    #[test]
    fn a_header_announcing_more_than_64_kib_is_refused() {
        let header = (MAX_MESSAGE as u32 + 1).to_be_bytes();

        assert_eq!(body_length(header), Err(WireError::TooLarge(MAX_MESSAGE + 1)));
    }

    #[test]
    fn a_message_larger_than_64_kib_is_not_written() {
        let message = CastMessage::text("sender-0", "web-5", "urn:x-cast:com.google.cast.media", "x".repeat(MAX_MESSAGE));

        assert!(matches!(message.to_frame(), Err(WireError::TooLarge(_))));
    }
}
