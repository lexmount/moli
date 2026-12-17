struct Tiff<'a> {
    bytes: &'a [u8],
    little_endian: bool,
}

impl<'a> Tiff<'a> {
    fn new(bytes: &'a [u8]) -> Option<Self> {
        let bytes = bytes.strip_prefix(b"Exif\0\0").unwrap_or(bytes);
        let little_endian = match bytes.get(..2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let tiff = Self {
            bytes,
            little_endian,
        };
        (tiff.u16(bytes.get(2..)?)? == 42).then_some(tiff)
    }

    fn u16(&self, bytes: &[u8]) -> Option<u16> {
        let field = bytes.first_chunk::<2>().copied()?;
        Some(if self.little_endian {
            u16::from_le_bytes(field)
        } else {
            u16::from_be_bytes(field)
        })
    }

    fn u32(&self, bytes: &[u8]) -> Option<u32> {
        let field = bytes.first_chunk::<4>().copied()?;
        Some(if self.little_endian {
            u32::from_le_bytes(field)
        } else {
            u32::from_be_bytes(field)
        })
    }

    fn directory(&self, offset: u32) -> Option<&'a [u8]> {
        let directory = self.bytes.get(usize::try_from(offset).ok()?..)?;
        let (count, entries) = directory.split_at_checked(2)?;
        entries.get(..usize::from(self.u16(count)?) * 12)
    }

    fn single_entry(&self, entries: &'a [u8], tag: u16) -> Option<(u16, &'a [u8])> {
        let entry = entries
            .as_chunks::<12>()
            .0
            .iter()
            .find(|entry| self.u16(*entry) == Some(tag))?;
        (self.u32(&entry[4..])? == 1).then_some((self.u16(&entry[2..])?, &entry[8..]))
    }

    fn unsigned(&self, entries: &'a [u8], tag: u16) -> Option<u32> {
        let (format, value) = self.single_entry(entries, tag)?;
        match format {
            3 => self.u16(value).map(u32::from),
            4 => self.u32(value),
            _ => None,
        }
    }

    fn rational(&self, entries: &'a [u8], tag: u16) -> Option<(u32, u32)> {
        let (5, offset) = self.single_entry(entries, tag)? else {
            return None;
        };
        let value = self.bytes.get(usize::try_from(self.u32(offset)?).ok()?..)?;
        Some((self.u32(value)?, self.u32(value.get(4..)?)?))
    }
}

pub(super) fn preferred_density_corrected_dimensions(
    exif: &[u8],
    physical_width: u32,
    physical_height: u32,
) -> Option<(u32, u32)> {
    let tiff = Tiff::new(exif)?;
    let root = tiff.directory(tiff.u32(tiff.bytes.get(4..)?)?)?;
    // Only inches define the CSS points-per-inch conversion.
    if tiff.unsigned(root, 0x0128)? != 2 {
        return None;
    }
    let metadata = tiff.directory(tiff.unsigned(root, 0x8769)?)?;
    let width = tiff.unsigned(metadata, 0xa002)?;
    let height = tiff.unsigned(metadata, 0xa003)?;
    let resolution_x = tiff.rational(root, 0x011a)?;
    let resolution_y = tiff.rational(root, 0x011b)?;
    (matches_resolution(physical_width, width, resolution_x)
        && matches_resolution(physical_height, height, resolution_y))
    .then_some((width, height))
}

fn matches_resolution(physical: u32, preferred: u32, (numerator, denominator): (u32, u32)) -> bool {
    preferred > 0
        && numerator > 0
        && denominator > 0
        && u128::from(physical) * 72 * u128::from(denominator)
            == u128::from(preferred) * u128::from(numerator)
}
