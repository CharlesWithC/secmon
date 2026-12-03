use serde::{Serialize, de::DeserializeOwned};
use std::io::{Read, Result, Write};

/// Size of message header in bytes.
///
/// The message header is an integer that indicates the length of the payload.
const HEADER_SIZE: usize = 4;

/// Trait for serializing and deserializing data.
pub trait IOSerialized {
    /// Serialize `data` and write serialized buffer.
    fn write<T: Serialize>(&mut self, data: &T) -> Result<()>;
    /// Read buffer and return deserialized data.
    fn read<T: DeserializeOwned>(&mut self) -> Result<T>;
    /// Read buffer of up to `limit` bytes and return deserialized data.
    ///
    /// Return an error if buffer is over size limit.
    fn read_upto<T: DeserializeOwned>(&mut self, limit: usize) -> Result<T>;
}

/// Implementation of `IOSerialized` for structs that implement `Read` and `Write`.
///
/// The length of serialized data is written before the serialized data.
///
/// The serialized data must be smaller than 2^(8 * HEADER_SIZE) bytes.
impl<S: Read + Write> IOSerialized for S {
    fn write<T: Serialize>(&mut self, data: &T) -> Result<()> {
        let mut buf =
            postcard::to_extend(data, vec![0u8; HEADER_SIZE]).expect("data should be serializable");
        assert!(
            u32::try_from(buf.len() - HEADER_SIZE).is_ok(),
            "serialized data should be smaller than {} bytes",
            u32::MAX
        );
        let len = (buf.len() - HEADER_SIZE) as u32;
        buf[..HEADER_SIZE].copy_from_slice(&len.to_be_bytes());
        self.write_all(&buf)
    }

    fn read<T: DeserializeOwned>(&mut self) -> Result<T> {
        self.read_upto(u32::MAX as usize)
    }

    fn read_upto<T: DeserializeOwned>(&mut self, limit: usize) -> Result<T> {
        let mut len_buf = [0u8; HEADER_SIZE];
        self.read_exact(&mut len_buf)?;
        let len = u32::from_be_bytes(len_buf) as usize;
        if len > limit {
            return Err(std::io::Error::new(
                std::io::ErrorKind::FileTooLarge,
                format!("data is of {len} bytes, but limit is {limit} bytes"),
            ));
        }

        let mut data = vec![0u8; len];
        self.read_exact(&mut data)?;

        let decoded = postcard::from_bytes(&data)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        Ok(decoded)
    }
}
