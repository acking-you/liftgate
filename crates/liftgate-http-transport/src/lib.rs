//! HTTP request execution, binary Connect streaming, and incremental server-sent event framing.
pub mod error;
pub mod sse;
pub mod transport;

pub use transport::{
    DefaultHttpTransport, HttpBinaryTransport, HttpByteStream, HttpBytesResponse, HttpHeadResponse,
    HttpJsonResponse, HttpRequestSpec, HttpSseStream, HttpSseTransport,
};
