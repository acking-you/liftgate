//! Safe, bounds-checked, zero-`unsafe` Protobuf v3 binary wire encoder and decoder.

use std::collections::BTreeMap;

use bytes::Bytes;
use thiserror::Error;

/// Maximum nested submessage or group recursion depth accepted by [`ProtoReader`].
pub const MAX_PROTO_RECURSION_DEPTH: u8 = 32;

/// Maximum Protobuf field number (`2^29 - 1`, per the Protobuf wire specification).
pub const MAX_PROTO_FIELD_NUMBER: u32 = (1 << 29) - 1;

/// Protobuf binary wire type encoded in the low 3 bits of every field tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireType {
    Varint,
    Bit64,
    LengthDelimited,
    StartGroup,
    EndGroup,
    Bit32,
}

impl WireType {
    #[must_use]
    pub const fn to_u32(self) -> u32 {
        match self {
            Self::Varint => 0,
            Self::Bit64 => 1,
            Self::LengthDelimited => 2,
            Self::StartGroup => 3,
            Self::EndGroup => 4,
            Self::Bit32 => 5,
        }
    }

    pub const fn from_u32(raw: u32) -> Result<Self, ProtoDecodeError> {
        match raw {
            0 => Ok(Self::Varint),
            1 => Ok(Self::Bit64),
            2 => Ok(Self::LengthDelimited),
            3 => Ok(Self::StartGroup),
            4 => Ok(Self::EndGroup),
            5 => Ok(Self::Bit32),
            _ => Err(ProtoDecodeError::InvalidWireType { raw }),
        }
    }
}

/// Typed Protobuf v3 binary wire decoding failure.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ProtoDecodeError {
    #[error("truncated protobuf input while reading {context}")]
    Truncated { context: &'static str },

    #[error("protobuf varint exceeded 64-bit integer bounds")]
    VarintOverflow,

    #[error("invalid protobuf field number {field_number}")]
    InvalidFieldNumber { field_number: u32 },

    #[error("invalid protobuf wire type {raw}")]
    InvalidWireType { raw: u32 },

    #[error(
        "unexpected protobuf wire type for field {field_number}: expected {expected:?}, got {actual:?}"
    )]
    UnexpectedWireType {
        field_number: u32,
        expected: WireType,
        actual: WireType,
    },

    #[error("invalid UTF-8 in protobuf string field {field_number}")]
    InvalidUtf8 {
        field_number: u32,
        #[source]
        source: std::str::Utf8Error,
    },

    #[error("protobuf nesting exceeded maximum depth of {max_depth}")]
    RecursionLimitExceeded { max_depth: u8 },

    #[error("unmatched protobuf end-group tag for field {field_number}")]
    UnmatchedEndGroup { field_number: u32 },
}

impl ProtoDecodeError {
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::Truncated { .. }
            | Self::VarintOverflow
            | Self::InvalidFieldNumber { .. }
            | Self::InvalidWireType { .. }
            | Self::UnexpectedWireType { .. }
            | Self::InvalidUtf8 { .. }
            | Self::RecursionLimitExceeded { .. }
            | Self::UnmatchedEndGroup { .. } => false,
        }
    }
}

/// Trait implemented by Protobuf v3 message structs.
pub trait ProtoMessage: Default + Sized {
    fn encode_fields(&self, writer: &mut ProtoWriter);

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError>;

    #[must_use]
    fn encode_to_vec(&self) -> Vec<u8> {
        let mut writer = ProtoWriter::new();
        self.encode_fields(&mut writer);
        writer.into_vec()
    }

    #[must_use]
    fn encode_to_bytes(&self) -> Bytes {
        Bytes::from(self.encode_to_vec())
    }

    fn decode(buf: &[u8]) -> Result<Self, ProtoDecodeError> {
        let mut msg = Self::default();
        msg.merge_from_slice(buf)?;
        Ok(msg)
    }

    fn merge_from_slice(&mut self, buf: &[u8]) -> Result<(), ProtoDecodeError> {
        let mut reader = ProtoReader::new(buf);
        self.merge(&mut reader)
    }

    fn merge(&mut self, reader: &mut ProtoReader<'_>) -> Result<(), ProtoDecodeError> {
        while let Some((field_number, wire_type)) = reader.read_tag()? {
            self.merge_field(field_number, wire_type, reader)?;
        }
        Ok(())
    }
}

/// Trait implemented by Protobuf v3 enum types backed by `i32` discriminants.
pub trait ProtoEnum: Copy + Default + PartialEq + Eq {
    fn to_i32(self) -> i32;
    fn from_i32(value: i32) -> Self;
}

/// Safe Protobuf v3 binary wire encoder.
#[derive(Clone, Debug, Default)]
pub struct ProtoWriter {
    buf: Vec<u8>,
}

impl ProtoWriter {
    #[must_use]
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            buf: Vec::with_capacity(capacity),
        }
    }

    pub fn clear(&mut self) {
        self.buf.clear();
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    #[must_use]
    pub fn into_vec(self) -> Vec<u8> {
        self.buf
    }

    #[must_use]
    pub fn into_bytes(self) -> Bytes {
        Bytes::from(self.buf)
    }

    pub fn put_varint(&mut self, mut value: u64) {
        while value >= 0x80 {
            let low = (value as u8) | 0x80;
            self.buf.push(low);
            value >>= 7;
        }
        self.buf.push(value as u8);
    }

    pub fn put_tag(&mut self, field_number: u32, wire_type: WireType) {
        let tag = (u64::from(field_number) << 3) | u64::from(wire_type.to_u32());
        self.put_varint(tag);
    }

    pub fn put_fixed32(&mut self, value: u32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn put_fixed64(&mut self, value: u64) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn put_length_delimited(&mut self, bytes: &[u8]) {
        self.put_varint(bytes.len() as u64);
        self.buf.extend_from_slice(bytes);
    }

    // ---- Unconditional field writers (used by `optional` and `oneof` fields) ----

    pub fn write_raw_bool_field(&mut self, field_number: u32, value: bool) {
        self.put_tag(field_number, WireType::Varint);
        self.put_varint(u64::from(value));
    }

    pub fn write_raw_u32_field(&mut self, field_number: u32, value: u32) {
        self.put_tag(field_number, WireType::Varint);
        self.put_varint(u64::from(value));
    }

    pub fn write_raw_u64_field(&mut self, field_number: u32, value: u64) {
        self.put_tag(field_number, WireType::Varint);
        self.put_varint(value);
    }

    pub fn write_raw_i32_field(&mut self, field_number: u32, value: i32) {
        self.put_tag(field_number, WireType::Varint);
        // Protobuf `int32` and `enum` sign-extend negative values to 10-byte 64-bit varints.
        self.put_varint(i64::from(value) as u64);
    }

    pub fn write_raw_i64_field(&mut self, field_number: u32, value: i64) {
        self.put_tag(field_number, WireType::Varint);
        self.put_varint(value as u64);
    }

    pub fn write_raw_sint32_field(&mut self, field_number: u32, value: i32) {
        self.put_tag(field_number, WireType::Varint);
        self.put_varint(u64::from(encode_zigzag32(value)));
    }

    pub fn write_raw_sint64_field(&mut self, field_number: u32, value: i64) {
        self.put_tag(field_number, WireType::Varint);
        self.put_varint(encode_zigzag64(value));
    }

    pub fn write_raw_fixed32_field(&mut self, field_number: u32, value: u32) {
        self.put_tag(field_number, WireType::Bit32);
        self.put_fixed32(value);
    }

    pub fn write_raw_sfixed32_field(&mut self, field_number: u32, value: i32) {
        self.put_tag(field_number, WireType::Bit32);
        self.put_fixed32(value as u32);
    }

    pub fn write_raw_fixed64_field(&mut self, field_number: u32, value: u64) {
        self.put_tag(field_number, WireType::Bit64);
        self.put_fixed64(value);
    }

    pub fn write_raw_sfixed64_field(&mut self, field_number: u32, value: i64) {
        self.put_tag(field_number, WireType::Bit64);
        self.put_fixed64(value as u64);
    }

    pub fn write_raw_f32_field(&mut self, field_number: u32, value: f32) {
        self.put_tag(field_number, WireType::Bit32);
        self.put_fixed32(value.to_bits());
    }

    pub fn write_raw_f64_field(&mut self, field_number: u32, value: f64) {
        self.put_tag(field_number, WireType::Bit64);
        self.put_fixed64(value.to_bits());
    }

    pub fn write_raw_bytes_field(&mut self, field_number: u32, value: &[u8]) {
        self.put_tag(field_number, WireType::LengthDelimited);
        self.put_length_delimited(value);
    }

    pub fn write_raw_string_field(&mut self, field_number: u32, value: &str) {
        self.write_raw_bytes_field(field_number, value.as_bytes());
    }

    pub fn write_raw_enum_field<E: ProtoEnum>(&mut self, field_number: u32, value: E) {
        self.write_raw_i32_field(field_number, value.to_i32());
    }

    // ---- Implicit-presence proto3 scalar writers (omit zero/default values) ----

    pub fn write_bool(&mut self, field_number: u32, value: bool) {
        if value {
            self.write_raw_bool_field(field_number, true);
        }
    }

    pub fn write_u32(&mut self, field_number: u32, value: u32) {
        if value != 0 {
            self.write_raw_u32_field(field_number, value);
        }
    }

    pub fn write_u64(&mut self, field_number: u32, value: u64) {
        if value != 0 {
            self.write_raw_u64_field(field_number, value);
        }
    }

    pub fn write_i32(&mut self, field_number: u32, value: i32) {
        if value != 0 {
            self.write_raw_i32_field(field_number, value);
        }
    }

    pub fn write_i64(&mut self, field_number: u32, value: i64) {
        if value != 0 {
            self.write_raw_i64_field(field_number, value);
        }
    }

    pub fn write_sint32(&mut self, field_number: u32, value: i32) {
        if value != 0 {
            self.write_raw_sint32_field(field_number, value);
        }
    }

    pub fn write_sint64(&mut self, field_number: u32, value: i64) {
        if value != 0 {
            self.write_raw_sint64_field(field_number, value);
        }
    }

    pub fn write_fixed32(&mut self, field_number: u32, value: u32) {
        if value != 0 {
            self.write_raw_fixed32_field(field_number, value);
        }
    }

    pub fn write_sfixed32(&mut self, field_number: u32, value: i32) {
        if value != 0 {
            self.write_raw_sfixed32_field(field_number, value);
        }
    }

    pub fn write_fixed64(&mut self, field_number: u32, value: u64) {
        if value != 0 {
            self.write_raw_fixed64_field(field_number, value);
        }
    }

    pub fn write_sfixed64(&mut self, field_number: u32, value: i64) {
        if value != 0 {
            self.write_raw_sfixed64_field(field_number, value);
        }
    }

    pub fn write_f32(&mut self, field_number: u32, value: f32) {
        if value.to_bits() != 0 {
            self.write_raw_f32_field(field_number, value);
        }
    }

    pub fn write_f64(&mut self, field_number: u32, value: f64) {
        if value.to_bits() != 0 {
            self.write_raw_f64_field(field_number, value);
        }
    }

    pub fn write_bytes(&mut self, field_number: u32, value: &[u8]) {
        if !value.is_empty() {
            self.write_raw_bytes_field(field_number, value);
        }
    }

    pub fn write_string(&mut self, field_number: u32, value: &str) {
        if !value.is_empty() {
            self.write_raw_string_field(field_number, value);
        }
    }

    pub fn write_enum<E: ProtoEnum>(&mut self, field_number: u32, value: E) {
        let raw = value.to_i32();
        if raw != 0 {
            self.write_raw_i32_field(field_number, raw);
        }
    }

    // ---- Explicit-presence (`optional`) proto3 scalar writers ----

    pub fn write_opt_bool(&mut self, field_number: u32, value: Option<bool>) {
        if let Some(v) = value {
            self.write_raw_bool_field(field_number, v);
        }
    }

    pub fn write_opt_u32(&mut self, field_number: u32, value: Option<u32>) {
        if let Some(v) = value {
            self.write_raw_u32_field(field_number, v);
        }
    }

    pub fn write_opt_u64(&mut self, field_number: u32, value: Option<u64>) {
        if let Some(v) = value {
            self.write_raw_u64_field(field_number, v);
        }
    }

    pub fn write_opt_i32(&mut self, field_number: u32, value: Option<i32>) {
        if let Some(v) = value {
            self.write_raw_i32_field(field_number, v);
        }
    }

    pub fn write_opt_i64(&mut self, field_number: u32, value: Option<i64>) {
        if let Some(v) = value {
            self.write_raw_i64_field(field_number, v);
        }
    }

    pub fn write_opt_f32(&mut self, field_number: u32, value: Option<f32>) {
        if let Some(v) = value {
            self.write_raw_f32_field(field_number, v);
        }
    }

    pub fn write_opt_f64(&mut self, field_number: u32, value: Option<f64>) {
        if let Some(v) = value {
            self.write_raw_f64_field(field_number, v);
        }
    }

    pub fn write_opt_string(&mut self, field_number: u32, value: Option<&str>) {
        if let Some(v) = value {
            self.write_raw_string_field(field_number, v);
        }
    }

    pub fn write_opt_bytes(&mut self, field_number: u32, value: Option<&[u8]>) {
        if let Some(v) = value {
            self.write_raw_bytes_field(field_number, v);
        }
    }

    pub fn write_opt_enum<E: ProtoEnum>(&mut self, field_number: u32, value: Option<E>) {
        if let Some(v) = value {
            self.write_raw_enum_field(field_number, v);
        }
    }

    // ---- Submessages, repeated fields, and maps ----

    pub fn write_message<M: ProtoMessage>(&mut self, field_number: u32, msg: &M) {
        let mut sub = Self::new();
        msg.encode_fields(&mut sub);
        self.write_raw_bytes_field(field_number, sub.as_slice());
    }

    pub fn write_opt_message<M: ProtoMessage>(&mut self, field_number: u32, msg: Option<&M>) {
        if let Some(m) = msg {
            self.write_message(field_number, m);
        }
    }

    pub fn write_repeated_string(&mut self, field_number: u32, items: &[String]) {
        for item in items {
            self.write_raw_string_field(field_number, item);
        }
    }

    pub fn write_repeated_bytes(&mut self, field_number: u32, items: &[Bytes]) {
        for item in items {
            self.write_raw_bytes_field(field_number, item);
        }
    }

    pub fn write_repeated_message<M: ProtoMessage>(&mut self, field_number: u32, items: &[M]) {
        let mut sub = Self::new();
        for item in items {
            sub.clear();
            item.encode_fields(&mut sub);
            self.write_raw_bytes_field(field_number, sub.as_slice());
        }
    }

    pub fn write_packed_u32(&mut self, field_number: u32, items: &[u32]) {
        if items.is_empty() {
            return;
        }
        let mut sub = Self::with_capacity(items.len());
        for &v in items {
            sub.put_varint(u64::from(v));
        }
        self.write_raw_bytes_field(field_number, sub.as_slice());
    }

    pub fn write_packed_u64(&mut self, field_number: u32, items: &[u64]) {
        if items.is_empty() {
            return;
        }
        let mut sub = Self::with_capacity(items.len());
        for &v in items {
            sub.put_varint(v);
        }
        self.write_raw_bytes_field(field_number, sub.as_slice());
    }

    pub fn write_packed_i32(&mut self, field_number: u32, items: &[i32]) {
        if items.is_empty() {
            return;
        }
        let mut sub = Self::with_capacity(items.len());
        for &v in items {
            sub.put_varint(i64::from(v) as u64);
        }
        self.write_raw_bytes_field(field_number, sub.as_slice());
    }

    pub fn write_packed_i64(&mut self, field_number: u32, items: &[i64]) {
        if items.is_empty() {
            return;
        }
        let mut sub = Self::with_capacity(items.len());
        for &v in items {
            sub.put_varint(v as u64);
        }
        self.write_raw_bytes_field(field_number, sub.as_slice());
    }

    pub fn write_packed_bool(&mut self, field_number: u32, items: &[bool]) {
        if items.is_empty() {
            return;
        }
        let mut sub = Self::with_capacity(items.len());
        for &v in items {
            sub.put_varint(u64::from(v));
        }
        self.write_raw_bytes_field(field_number, sub.as_slice());
    }

    pub fn write_packed_f32(&mut self, field_number: u32, items: &[f32]) {
        if items.is_empty() {
            return;
        }
        let mut sub = Self::with_capacity(items.len().saturating_mul(4));
        for &v in items {
            sub.put_fixed32(v.to_bits());
        }
        self.write_raw_bytes_field(field_number, sub.as_slice());
    }

    pub fn write_packed_f64(&mut self, field_number: u32, items: &[f64]) {
        if items.is_empty() {
            return;
        }
        let mut sub = Self::with_capacity(items.len().saturating_mul(8));
        for &v in items {
            sub.put_fixed64(v.to_bits());
        }
        self.write_raw_bytes_field(field_number, sub.as_slice());
    }

    pub fn write_packed_enum<E: ProtoEnum>(&mut self, field_number: u32, items: &[E]) {
        if items.is_empty() {
            return;
        }
        let mut sub = Self::with_capacity(items.len());
        for &v in items {
            sub.put_varint(i64::from(v.to_i32()) as u64);
        }
        self.write_raw_bytes_field(field_number, sub.as_slice());
    }

    pub fn write_string_map(&mut self, field_number: u32, map: &BTreeMap<String, String>) {
        if map.is_empty() {
            return;
        }
        let mut sub = Self::new();
        for (k, v) in map {
            sub.clear();
            sub.write_string(1, k);
            sub.write_string(2, v);
            self.write_raw_bytes_field(field_number, sub.as_slice());
        }
    }

    pub fn write_string_message_map<M: ProtoMessage>(
        &mut self,
        field_number: u32,
        map: &BTreeMap<String, M>,
    ) {
        if map.is_empty() {
            return;
        }
        let mut sub = Self::new();
        for (k, v) in map {
            sub.clear();
            sub.write_string(1, k);
            sub.write_message(2, v);
            self.write_raw_bytes_field(field_number, sub.as_slice());
        }
    }
}

/// Bounds-checked Protobuf v3 binary wire reader with zero raw slice indexing.
#[derive(Clone, Debug)]
pub struct ProtoReader<'a> {
    buf: &'a [u8],
    depth: u8,
}

impl<'a> ProtoReader<'a> {
    #[must_use]
    pub const fn new(buf: &'a [u8]) -> Self {
        Self { buf, depth: 0 }
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    #[must_use]
    pub const fn remaining(&self) -> usize {
        self.buf.len()
    }

    fn take_byte(&mut self, context: &'static str) -> Result<u8, ProtoDecodeError> {
        let Some((&byte, rest)) = self.buf.split_first() else {
            return Err(ProtoDecodeError::Truncated { context });
        };
        self.buf = rest;
        Ok(byte)
    }

    fn take_bytes(
        &mut self,
        len: usize,
        context: &'static str,
    ) -> Result<&'a [u8], ProtoDecodeError> {
        let Some((head, tail)) = self.buf.split_at_checked(len) else {
            return Err(ProtoDecodeError::Truncated { context });
        };
        self.buf = tail;
        Ok(head)
    }

    pub fn read_varint(&mut self) -> Result<u64, ProtoDecodeError> {
        let mut acc = 0u64;
        let mut shift = 0u32;
        while shift < 64 {
            let byte = self.take_byte("varint")?;
            let payload = u64::from(byte & 0x7f);
            if shift == 63 && payload > 1 {
                return Err(ProtoDecodeError::VarintOverflow);
            }
            acc |= payload << shift;
            if byte & 0x80 == 0 {
                return Ok(acc);
            }
            shift += 7;
        }
        Err(ProtoDecodeError::VarintOverflow)
    }

    pub fn read_tag(&mut self) -> Result<Option<(u32, WireType)>, ProtoDecodeError> {
        if self.buf.is_empty() {
            return Ok(None);
        }
        let raw = self.read_varint()?;
        let tag32 = u32::try_from(raw).map_err(|_| ProtoDecodeError::VarintOverflow)?;
        let field_number = tag32 >> 3;
        if field_number == 0 || field_number > MAX_PROTO_FIELD_NUMBER {
            return Err(ProtoDecodeError::InvalidFieldNumber { field_number });
        }
        let wire_type = WireType::from_u32(tag32 & 0x07)?;
        Ok(Some((field_number, wire_type)))
    }

    fn expect_wire(
        field_number: u32,
        expected: WireType,
        actual: WireType,
    ) -> Result<(), ProtoDecodeError> {
        if expected == actual {
            Ok(())
        } else {
            Err(ProtoDecodeError::UnexpectedWireType {
                field_number,
                expected,
                actual,
            })
        }
    }

    pub fn read_bool(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<bool, ProtoDecodeError> {
        Self::expect_wire(field_number, WireType::Varint, wire_type)?;
        Ok(self.read_varint()? != 0)
    }

    pub fn read_u32(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<u32, ProtoDecodeError> {
        Self::expect_wire(field_number, WireType::Varint, wire_type)?;
        Ok(self.read_varint()? as u32)
    }

    pub fn read_u64(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<u64, ProtoDecodeError> {
        Self::expect_wire(field_number, WireType::Varint, wire_type)?;
        self.read_varint()
    }

    pub fn read_i32(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<i32, ProtoDecodeError> {
        Self::expect_wire(field_number, WireType::Varint, wire_type)?;
        Ok(self.read_varint()? as i32)
    }

    pub fn read_i64(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<i64, ProtoDecodeError> {
        Self::expect_wire(field_number, WireType::Varint, wire_type)?;
        Ok(self.read_varint()? as i64)
    }

    pub fn read_sint32(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<i32, ProtoDecodeError> {
        Self::expect_wire(field_number, WireType::Varint, wire_type)?;
        Ok(decode_zigzag32(self.read_varint()? as u32))
    }

    pub fn read_sint64(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<i64, ProtoDecodeError> {
        Self::expect_wire(field_number, WireType::Varint, wire_type)?;
        Ok(decode_zigzag64(self.read_varint()?))
    }

    pub fn read_enum<E: ProtoEnum>(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<E, ProtoDecodeError> {
        Ok(E::from_i32(self.read_i32(field_number, wire_type)?))
    }

    pub fn read_fixed32(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<u32, ProtoDecodeError> {
        Self::expect_wire(field_number, WireType::Bit32, wire_type)?;
        let raw = self.take_bytes(4, "fixed32")?;
        let arr = <[u8; 4]>::try_from(raw)
            .map_err(|_| ProtoDecodeError::Truncated { context: "fixed32" })?;
        Ok(u32::from_le_bytes(arr))
    }

    pub fn read_sfixed32(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<i32, ProtoDecodeError> {
        Ok(self.read_fixed32(field_number, wire_type)? as i32)
    }

    pub fn read_fixed64(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<u64, ProtoDecodeError> {
        Self::expect_wire(field_number, WireType::Bit64, wire_type)?;
        let raw = self.take_bytes(8, "fixed64")?;
        let arr = <[u8; 8]>::try_from(raw)
            .map_err(|_| ProtoDecodeError::Truncated { context: "fixed64" })?;
        Ok(u64::from_le_bytes(arr))
    }

    pub fn read_sfixed64(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<i64, ProtoDecodeError> {
        Ok(self.read_fixed64(field_number, wire_type)? as i64)
    }

    pub fn read_f32(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<f32, ProtoDecodeError> {
        Ok(f32::from_bits(self.read_fixed32(field_number, wire_type)?))
    }

    pub fn read_f64(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<f64, ProtoDecodeError> {
        Ok(f64::from_bits(self.read_fixed64(field_number, wire_type)?))
    }

    pub fn read_bytes_slice(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<&'a [u8], ProtoDecodeError> {
        Self::expect_wire(field_number, WireType::LengthDelimited, wire_type)?;
        let raw_len = self.read_varint()?;
        let len = usize::try_from(raw_len).map_err(|_| ProtoDecodeError::Truncated {
            context: "length-delimited payload",
        })?;
        self.take_bytes(len, "length-delimited payload")
    }

    pub fn read_bytes(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<Bytes, ProtoDecodeError> {
        Ok(Bytes::copy_from_slice(
            self.read_bytes_slice(field_number, wire_type)?,
        ))
    }

    pub fn read_str(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<&'a str, ProtoDecodeError> {
        let slice = self.read_bytes_slice(field_number, wire_type)?;
        std::str::from_utf8(slice).map_err(|source| ProtoDecodeError::InvalidUtf8 {
            field_number,
            source,
        })
    }

    pub fn read_string(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<String, ProtoDecodeError> {
        Ok(self.read_str(field_number, wire_type)?.to_owned())
    }

    pub fn read_subreader(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<ProtoReader<'a>, ProtoDecodeError> {
        let next_depth = self
            .depth
            .checked_add(1)
            .filter(|&d| d <= MAX_PROTO_RECURSION_DEPTH)
            .ok_or(ProtoDecodeError::RecursionLimitExceeded {
                max_depth: MAX_PROTO_RECURSION_DEPTH,
            })?;
        let slice = self.read_bytes_slice(field_number, wire_type)?;
        Ok(ProtoReader {
            buf: slice,
            depth: next_depth,
        })
    }

    pub fn read_message<M: ProtoMessage>(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<M, ProtoDecodeError> {
        let mut msg = M::default();
        self.merge_message(field_number, wire_type, &mut msg)?;
        Ok(msg)
    }

    pub fn merge_message<M: ProtoMessage>(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        target: &mut M,
    ) -> Result<(), ProtoDecodeError> {
        let mut sub = self.read_subreader(field_number, wire_type)?;
        target.merge(&mut sub)
    }

    // ---- Repeated scalar readers (accept BOTH packed LengthDelimited and unpacked elements) ----

    pub fn read_repeated_u32(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        out: &mut Vec<u32>,
    ) -> Result<(), ProtoDecodeError> {
        match wire_type {
            WireType::Varint => out.push(self.read_varint()? as u32),
            WireType::LengthDelimited => {
                let mut sub = self.read_subreader(field_number, wire_type)?;
                while !sub.is_empty() {
                    out.push(sub.read_varint()? as u32);
                }
            }
            other => {
                return Err(ProtoDecodeError::UnexpectedWireType {
                    field_number,
                    expected: WireType::LengthDelimited,
                    actual: other,
                });
            }
        }
        Ok(())
    }

    pub fn read_repeated_u64(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        out: &mut Vec<u64>,
    ) -> Result<(), ProtoDecodeError> {
        match wire_type {
            WireType::Varint => out.push(self.read_varint()?),
            WireType::LengthDelimited => {
                let mut sub = self.read_subreader(field_number, wire_type)?;
                while !sub.is_empty() {
                    out.push(sub.read_varint()?);
                }
            }
            other => {
                return Err(ProtoDecodeError::UnexpectedWireType {
                    field_number,
                    expected: WireType::LengthDelimited,
                    actual: other,
                });
            }
        }
        Ok(())
    }

    pub fn read_repeated_i32(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        out: &mut Vec<i32>,
    ) -> Result<(), ProtoDecodeError> {
        match wire_type {
            WireType::Varint => out.push(self.read_varint()? as i32),
            WireType::LengthDelimited => {
                let mut sub = self.read_subreader(field_number, wire_type)?;
                while !sub.is_empty() {
                    out.push(sub.read_varint()? as i32);
                }
            }
            other => {
                return Err(ProtoDecodeError::UnexpectedWireType {
                    field_number,
                    expected: WireType::LengthDelimited,
                    actual: other,
                });
            }
        }
        Ok(())
    }

    pub fn read_repeated_i64(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        out: &mut Vec<i64>,
    ) -> Result<(), ProtoDecodeError> {
        match wire_type {
            WireType::Varint => out.push(self.read_varint()? as i64),
            WireType::LengthDelimited => {
                let mut sub = self.read_subreader(field_number, wire_type)?;
                while !sub.is_empty() {
                    out.push(sub.read_varint()? as i64);
                }
            }
            other => {
                return Err(ProtoDecodeError::UnexpectedWireType {
                    field_number,
                    expected: WireType::LengthDelimited,
                    actual: other,
                });
            }
        }
        Ok(())
    }

    pub fn read_repeated_bool(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        out: &mut Vec<bool>,
    ) -> Result<(), ProtoDecodeError> {
        match wire_type {
            WireType::Varint => out.push(self.read_varint()? != 0),
            WireType::LengthDelimited => {
                let mut sub = self.read_subreader(field_number, wire_type)?;
                while !sub.is_empty() {
                    out.push(sub.read_varint()? != 0);
                }
            }
            other => {
                return Err(ProtoDecodeError::UnexpectedWireType {
                    field_number,
                    expected: WireType::LengthDelimited,
                    actual: other,
                });
            }
        }
        Ok(())
    }

    pub fn read_repeated_f32(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        out: &mut Vec<f32>,
    ) -> Result<(), ProtoDecodeError> {
        match wire_type {
            WireType::Bit32 => out.push(self.read_f32(field_number, wire_type)?),
            WireType::LengthDelimited => {
                let mut sub = self.read_subreader(field_number, wire_type)?;
                while !sub.is_empty() {
                    out.push(sub.read_f32(field_number, WireType::Bit32)?);
                }
            }
            other => {
                return Err(ProtoDecodeError::UnexpectedWireType {
                    field_number,
                    expected: WireType::LengthDelimited,
                    actual: other,
                });
            }
        }
        Ok(())
    }

    pub fn read_repeated_f64(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        out: &mut Vec<f64>,
    ) -> Result<(), ProtoDecodeError> {
        match wire_type {
            WireType::Bit64 => out.push(self.read_f64(field_number, wire_type)?),
            WireType::LengthDelimited => {
                let mut sub = self.read_subreader(field_number, wire_type)?;
                while !sub.is_empty() {
                    out.push(sub.read_f64(field_number, WireType::Bit64)?);
                }
            }
            other => {
                return Err(ProtoDecodeError::UnexpectedWireType {
                    field_number,
                    expected: WireType::LengthDelimited,
                    actual: other,
                });
            }
        }
        Ok(())
    }

    pub fn read_repeated_enum<E: ProtoEnum>(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        out: &mut Vec<E>,
    ) -> Result<(), ProtoDecodeError> {
        match wire_type {
            WireType::Varint => out.push(E::from_i32(self.read_varint()? as i32)),
            WireType::LengthDelimited => {
                let mut sub = self.read_subreader(field_number, wire_type)?;
                while !sub.is_empty() {
                    out.push(E::from_i32(sub.read_varint()? as i32));
                }
            }
            other => {
                return Err(ProtoDecodeError::UnexpectedWireType {
                    field_number,
                    expected: WireType::LengthDelimited,
                    actual: other,
                });
            }
        }
        Ok(())
    }

    pub fn read_string_map_entry(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        map: &mut BTreeMap<String, String>,
    ) -> Result<(), ProtoDecodeError> {
        let mut sub = self.read_subreader(field_number, wire_type)?;
        let mut key = String::new();
        let mut val = String::new();
        while let Some((sub_field, sub_wire)) = sub.read_tag()? {
            match sub_field {
                1 => key = sub.read_string(1, sub_wire)?,
                2 => val = sub.read_string(2, sub_wire)?,
                _ => sub.skip_field(sub_field, sub_wire)?,
            }
        }
        map.insert(key, val);
        Ok(())
    }

    pub fn read_string_message_map_entry<M: ProtoMessage>(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        map: &mut BTreeMap<String, M>,
    ) -> Result<(), ProtoDecodeError> {
        let mut sub = self.read_subreader(field_number, wire_type)?;
        let mut key = String::new();
        let mut val = M::default();
        while let Some((sub_field, sub_wire)) = sub.read_tag()? {
            match sub_field {
                1 => key = sub.read_string(1, sub_wire)?,
                2 => sub.merge_message(2, sub_wire, &mut val)?,
                _ => sub.skip_field(sub_field, sub_wire)?,
            }
        }
        map.insert(key, val);
        Ok(())
    }

    /// Skips an unknown field of any Protobuf wire type (including nested legacy groups).
    pub fn skip_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
    ) -> Result<(), ProtoDecodeError> {
        match wire_type {
            WireType::Varint => {
                let _ = self.read_varint()?;
                Ok(())
            }
            WireType::Bit64 => {
                let _ = self.take_bytes(8, "skip 64-bit field")?;
                Ok(())
            }
            WireType::LengthDelimited => {
                let _ = self.read_bytes_slice(field_number, wire_type)?;
                Ok(())
            }
            WireType::Bit32 => {
                let _ = self.take_bytes(4, "skip 32-bit field")?;
                Ok(())
            }
            WireType::StartGroup => {
                let next_depth = self
                    .depth
                    .checked_add(1)
                    .filter(|&d| d <= MAX_PROTO_RECURSION_DEPTH)
                    .ok_or(ProtoDecodeError::RecursionLimitExceeded {
                        max_depth: MAX_PROTO_RECURSION_DEPTH,
                    })?;
                self.depth = next_depth;
                loop {
                    let Some((inner_field, inner_wire)) = self.read_tag()? else {
                        return Err(ProtoDecodeError::Truncated {
                            context: "unclosed start-group field",
                        });
                    };
                    if inner_wire == WireType::EndGroup {
                        if inner_field != field_number {
                            return Err(ProtoDecodeError::UnmatchedEndGroup {
                                field_number: inner_field,
                            });
                        }
                        self.depth = self.depth.saturating_sub(1);
                        return Ok(());
                    }
                    self.skip_field(inner_field, inner_wire)?;
                }
            }
            WireType::EndGroup => Err(ProtoDecodeError::UnmatchedEndGroup { field_number }),
        }
    }
}

#[must_use]
pub const fn encode_zigzag32(v: i32) -> u32 {
    ((v << 1) ^ (v >> 31)) as u32
}

#[must_use]
pub const fn decode_zigzag32(v: u32) -> i32 {
    ((v >> 1) as i32) ^ -((v & 1) as i32)
}

#[must_use]
pub const fn encode_zigzag64(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

#[must_use]
pub const fn decode_zigzag64(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, Default, PartialEq)]
    struct SampleNested {
        label: String,
        score: f64,
    }

    impl ProtoMessage for SampleNested {
        fn encode_fields(&self, writer: &mut ProtoWriter) {
            writer.write_string(1, &self.label);
            writer.write_f64(2, self.score);
        }

        fn merge_field(
            &mut self,
            field_number: u32,
            wire_type: WireType,
            reader: &mut ProtoReader<'_>,
        ) -> Result<(), ProtoDecodeError> {
            match field_number {
                1 => self.label = reader.read_string(1, wire_type)?,
                2 => self.score = reader.read_f64(2, wire_type)?,
                _ => reader.skip_field(field_number, wire_type)?,
            }
            Ok(())
        }
    }

    #[derive(Clone, Debug, Default, PartialEq)]
    struct SampleMessage {
        id: u64,
        neg_i32: i32,
        neg_i64: i64,
        flag: bool,
        opt_false: Option<bool>,
        ratio: f32,
        raw: Bytes,
        nums: Vec<u32>,
        tags: BTreeMap<String, String>,
        nested: Option<SampleNested>,
    }

    impl ProtoMessage for SampleMessage {
        fn encode_fields(&self, writer: &mut ProtoWriter) {
            writer.write_u64(1, self.id);
            writer.write_i32(2, self.neg_i32);
            writer.write_i64(3, self.neg_i64);
            writer.write_bool(4, self.flag);
            writer.write_opt_bool(5, self.opt_false);
            writer.write_f32(6, self.ratio);
            writer.write_bytes(7, &self.raw);
            writer.write_packed_u32(8, &self.nums);
            writer.write_string_map(9, &self.tags);
            writer.write_opt_message(10, self.nested.as_ref());
        }

        fn merge_field(
            &mut self,
            field_number: u32,
            wire_type: WireType,
            reader: &mut ProtoReader<'_>,
        ) -> Result<(), ProtoDecodeError> {
            match field_number {
                1 => self.id = reader.read_u64(1, wire_type)?,
                2 => self.neg_i32 = reader.read_i32(2, wire_type)?,
                3 => self.neg_i64 = reader.read_i64(3, wire_type)?,
                4 => self.flag = reader.read_bool(4, wire_type)?,
                5 => self.opt_false = Some(reader.read_bool(5, wire_type)?),
                6 => self.ratio = reader.read_f32(6, wire_type)?,
                7 => self.raw = reader.read_bytes(7, wire_type)?,
                8 => reader.read_repeated_u32(8, wire_type, &mut self.nums)?,
                9 => reader.read_string_map_entry(9, wire_type, &mut self.tags)?,
                10 => {
                    let sub = self.nested.get_or_insert_with(SampleNested::default);
                    reader.merge_message(10, wire_type, sub)?;
                }
                _ => reader.skip_field(field_number, wire_type)?,
            }
            Ok(())
        }
    }

    #[test]
    fn proto_roundtrip_handles_scalars_negative_varints_maps_packed_and_unknown_fields() {
        let mut tags = BTreeMap::new();
        tags.insert("env".to_owned(), "prod".to_owned());
        tags.insert("empty".to_owned(), String::new());
        let orig = SampleMessage {
            id: 9_876_543_210,
            neg_i32: -42,
            neg_i64: -9_000_000_000,
            flag: true,
            opt_false: Some(false),
            ratio: 3.25,
            raw: Bytes::from_static(&[0x00, 0xff, 0x80]),
            nums: vec![1, 150, 65_536],
            tags,
            nested: Some(SampleNested {
                label: "grok-4.5".to_owned(),
                score: 99.875,
            }),
        };

        let mut encoded = orig.encode_to_vec();
        // Append unknown fields of every wire type (varint, 64-bit, length-delimited, 32-bit, group)
        let mut extra = ProtoWriter::new();
        extra.write_u64(90, 12345);
        extra.write_raw_fixed64_field(91, 0xdead_beef_cafe_babe);
        extra.write_raw_string_field(92, "unknown-future-field");
        extra.write_raw_fixed32_field(93, 0x1234_5678);
        extra.put_tag(94, WireType::StartGroup);
        extra.write_u32(1, 77);
        extra.put_tag(94, WireType::EndGroup);
        // Also append an unpacked element on field 8 to test mixed packed + unpacked decoding
        extra.write_raw_u32_field(8, 999);
        encoded.extend_from_slice(extra.as_slice());

        let decoded = SampleMessage::decode(&encoded).expect("decode");
        let mut expected = orig;
        expected.nums.push(999);
        assert_eq!(decoded, expected);
    }

    #[test]
    fn proto_reader_rejects_malformed_and_truncated_inputs() {
        // 11-byte varint overflow
        let bad_varint = [
            0x08, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02,
        ];
        assert_eq!(
            SampleMessage::decode(&bad_varint),
            Err(ProtoDecodeError::VarintOverflow)
        );

        // Truncated length-delimited payload
        let truncated = [0x3a, 0x10, 0x01, 0x02];
        assert!(matches!(
            SampleMessage::decode(&truncated),
            Err(ProtoDecodeError::Truncated { .. })
        ));

        // Field number 0
        assert_eq!(
            SampleMessage::decode(&[0x00]),
            Err(ProtoDecodeError::InvalidFieldNumber { field_number: 0 })
        );
    }
}
