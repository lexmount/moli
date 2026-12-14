//! Raw TLS ClientHello parsing and JA4 computation for wire-fingerprint tests.

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};

pub(crate) const EXT_SERVER_NAME: u16 = 0x0000;
pub(crate) const EXT_SUPPORTED_GROUPS: u16 = 0x000a;
pub(crate) const EXT_SIGNATURE_ALGORITHMS: u16 = 0x000d;
pub(crate) const EXT_ALPN: u16 = 0x0010;
pub(crate) const EXT_COMPRESS_CERTIFICATE: u16 = 0x001b;
pub(crate) const EXT_SUPPORTED_VERSIONS: u16 = 0x002b;
pub(crate) const EXT_KEY_SHARE: u16 = 0x0033;
pub(crate) const EXT_ALPS: u16 = 0x44cd;

/// RFC 8701 reserves 0x?a?a code points with equal bytes.
pub(crate) fn is_grease(value: u16) -> bool {
    value & 0x0f0f == 0x0a0a && value >> 8 == value & 0xff
}

/// The fields of a ClientHello that browser fingerprints are built from, in
/// wire order. GREASE values are kept so tests can assert their presence.
#[derive(Clone, Debug, Default)]
pub(crate) struct ClientHello {
    pub(crate) ciphers: Vec<u16>,
    pub(crate) extensions: Vec<u16>,
    pub(crate) supported_groups: Vec<u16>,
    pub(crate) key_share_groups: Vec<u16>,
    pub(crate) signature_algorithms: Vec<u16>,
    pub(crate) supported_versions: Vec<u16>,
    pub(crate) alpn: Vec<String>,
    pub(crate) alps: Vec<String>,
    pub(crate) cert_compression: Vec<u16>,
    pub(crate) server_name: Option<String>,
}

/// Returns the complete handshake message once `buf` holds every TLS record
/// carrying it, or `None` while more bytes are needed.
pub(crate) fn client_hello_handshake(buf: &[u8]) -> Result<Option<Vec<u8>>> {
    let mut handshake = Vec::new();
    let mut offset = 0;
    while offset + 5 <= buf.len() {
        ensure!(buf[offset] == 22, "expected a TLS handshake record");
        let length = usize::from(u16::from_be_bytes([buf[offset + 3], buf[offset + 4]]));
        let Some(fragment) = buf.get(offset + 5..offset + 5 + length) else {
            return Ok(None);
        };
        handshake.extend_from_slice(fragment);
        offset += 5 + length;
        if handshake.len() >= 4 {
            let message_length = u24(&handshake[1..4]);
            if handshake.len() >= 4 + message_length {
                handshake.truncate(4 + message_length);
                return Ok(Some(handshake));
            }
        }
    }
    Ok(None)
}

fn u24(bytes: &[u8]) -> usize {
    (usize::from(bytes[0]) << 16) | (usize::from(bytes[1]) << 8) | usize::from(bytes[2])
}

struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        ensure!(self.bytes.len() >= length, "truncated ClientHello field");
        let (head, tail) = self.bytes.split_at(length);
        self.bytes = tail;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16> {
        let bytes = self.take(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn vec8(&mut self) -> Result<&'a [u8]> {
        let length = usize::from(self.u8()?);
        self.take(length)
    }

    fn vec16(&mut self) -> Result<&'a [u8]> {
        let length = usize::from(self.u16()?);
        self.take(length)
    }

    fn u16_list(bytes: &[u8]) -> Result<Vec<u16>> {
        ensure!(bytes.len().is_multiple_of(2), "odd-length u16 list");
        Ok(bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_be_bytes(*pair))
            .collect())
    }

    fn protocol_names(bytes: &'a [u8]) -> Result<Vec<String>> {
        let mut reader = Reader {
            bytes: Reader { bytes }.vec16()?,
        };
        let mut names = Vec::new();
        while !reader.bytes.is_empty() {
            names.push(String::from_utf8_lossy(reader.vec8()?).into_owned());
        }
        Ok(names)
    }
}

impl ClientHello {
    pub(crate) fn parse(handshake: &[u8]) -> Result<Self> {
        let mut reader = Reader { bytes: handshake };
        ensure!(reader.u8()? == 1, "handshake message is not a ClientHello");
        let length = u24(reader.take(3)?);
        let mut body = Reader {
            bytes: reader.take(length)?,
        };
        body.take(2 + 32)?;
        body.vec8()?;
        let mut hello = Self {
            ciphers: Reader::u16_list(body.vec16()?)?,
            ..Self::default()
        };
        body.vec8()?;
        let mut extensions = Reader {
            bytes: body.vec16()?,
        };
        while !extensions.bytes.is_empty() {
            let extension = extensions.u16()?;
            let data = extensions.vec16()?;
            hello.extensions.push(extension);
            hello.parse_extension(extension, data).with_context(|| {
                format!("failed to parse ClientHello extension {extension:#06x}")
            })?;
        }
        Ok(hello)
    }

    fn parse_extension(&mut self, extension: u16, data: &[u8]) -> Result<()> {
        let mut reader = Reader { bytes: data };
        match extension {
            EXT_SERVER_NAME => {
                let mut list = Reader {
                    bytes: reader.vec16()?,
                };
                if list.u8()? != 0 {
                    bail!("unexpected server_name type");
                }
                self.server_name = Some(String::from_utf8_lossy(list.vec16()?).into_owned());
            }
            EXT_SUPPORTED_GROUPS => self.supported_groups = Reader::u16_list(reader.vec16()?)?,
            EXT_SIGNATURE_ALGORITHMS => {
                self.signature_algorithms = Reader::u16_list(reader.vec16()?)?;
            }
            EXT_SUPPORTED_VERSIONS => {
                self.supported_versions = Reader::u16_list(reader.vec8()?)?;
            }
            EXT_ALPN => self.alpn = Reader::protocol_names(data)?,
            EXT_ALPS => self.alps = Reader::protocol_names(data)?,
            EXT_COMPRESS_CERTIFICATE => {
                self.cert_compression = Reader::u16_list(reader.vec8()?)?;
            }
            EXT_KEY_SHARE => {
                let mut shares = Reader {
                    bytes: reader.vec16()?,
                };
                while !shares.bytes.is_empty() {
                    self.key_share_groups.push(shares.u16()?);
                    shares.vec16()?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn hex_list(values: impl IntoIterator<Item = u16>) -> String {
        values
            .into_iter()
            .map(|value| format!("{value:04x}"))
            .collect::<Vec<_>>()
            .join(",")
    }

    fn sorted_ciphers(&self) -> Vec<u16> {
        let mut ciphers: Vec<_> = self
            .ciphers
            .iter()
            .copied()
            .filter(|v| !is_grease(*v))
            .collect();
        ciphers.sort_unstable();
        ciphers
    }

    fn sorted_fingerprint_extensions(&self) -> Vec<u16> {
        let mut extensions: Vec<_> = self
            .extensions
            .iter()
            .copied()
            .filter(|v| !is_grease(*v) && *v != EXT_SERVER_NAME && *v != EXT_ALPN)
            .collect();
        extensions.sort_unstable();
        extensions
    }

    fn ja4_a(&self) -> String {
        let version = match self
            .supported_versions
            .iter()
            .copied()
            .filter(|v| !is_grease(*v))
            .max()
        {
            Some(0x0304) => "13",
            Some(0x0303) => "12",
            _ => "00",
        };
        let sni = if self.extensions.contains(&EXT_SERVER_NAME) {
            'd'
        } else {
            'i'
        };
        let ciphers = self.ciphers.iter().filter(|v| !is_grease(**v)).count();
        let extensions = self.extensions.iter().filter(|v| !is_grease(**v)).count();
        let alpn = self.alpn.first().map_or_else(
            || "00".to_owned(),
            |first| {
                let first_char = first.chars().next().unwrap_or('0');
                let last_char = first.chars().last().unwrap_or('0');
                format!("{first_char}{last_char}")
            },
        );
        format!(
            "t{version}{sni}{:02}{:02}{alpn}",
            ciphers.min(99),
            extensions.min(99)
        )
    }

    fn ja4_c_raw(&self) -> String {
        let extensions = Self::hex_list(self.sorted_fingerprint_extensions());
        let signature_algorithms: Vec<_> = self
            .signature_algorithms
            .iter()
            .copied()
            .filter(|v| !is_grease(*v))
            .collect();
        if signature_algorithms.is_empty() {
            extensions
        } else {
            format!("{extensions}_{}", Self::hex_list(signature_algorithms))
        }
    }

    /// FoxIO JA4 in its raw (unhashed) form, matching tls.peet.ws `ja4_r`.
    pub(crate) fn ja4_r(&self) -> String {
        format!(
            "{}_{}_{}",
            self.ja4_a(),
            Self::hex_list(self.sorted_ciphers()),
            self.ja4_c_raw()
        )
    }

    pub(crate) fn ja4(&self) -> String {
        fn truncated_sha256(input: &str) -> String {
            if input.is_empty() {
                return "000000000000".to_owned();
            }
            Sha256::digest(input.as_bytes())
                .iter()
                .take(6)
                .map(|byte| format!("{byte:02x}"))
                .collect()
        }
        format!(
            "{}_{}_{}",
            self.ja4_a(),
            truncated_sha256(&Self::hex_list(self.sorted_ciphers())),
            truncated_sha256(&self.ja4_c_raw())
        )
    }
}
