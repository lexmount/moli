use std::num::NonZeroU32;

use shiguredo_libvpx::DecoderCodec;
use shiguredo_mp4::{
    BoxHeader, BoxType, Decode, Either,
    aux::SampleTableAccessor,
    boxes::{HdlrBox, MoovBox, SampleEntry, StblBox, StsdBox, TkhdBox, TrakBox},
};

use super::{
    MAX_ENCODED_VIDEO_BYTES, MAX_VIDEO_PACKETS, MatrixCoefficients, Packet, Primaries,
    TransferCharacteristics, VideoColorSpace, VideoDecodeControl, VideoError, VideoMetadata,
    VideoSource, padded_frame_pixels,
};

fn boxes(mut bytes: &[u8]) -> impl Iterator<Item = (BoxType, &[u8])> {
    std::iter::from_fn(move || {
        let (header, header_size) = BoxHeader::decode(bytes).ok()?;
        let size = match header.box_size.get() {
            0 => bytes.len(),
            size => usize::try_from(size).ok()?,
        };
        if size < header_size {
            return None;
        }
        let (box_bytes, remaining) = bytes.split_at_checked(size)?;
        bytes = remaining;
        Some((header.box_type, box_bytes))
    })
}

fn child(bytes: &[u8], box_type: [u8; 4]) -> Option<&[u8]> {
    boxes(bytes).find_map(|(kind, bytes)| (kind == BoxType::Normal(box_type)).then_some(bytes))
}

fn payload(bytes: &[u8]) -> Option<&[u8]> {
    let (_, size) = BoxHeader::decode(bytes).ok()?;
    bytes.get(size..)
}

fn first_video_description(bytes: &[u8]) -> Option<StsdBox> {
    let movie = payload(child(bytes, *b"moov")?)?;
    for (_, track) in boxes(movie).filter(|(kind, _)| *kind == TrakBox::TYPE) {
        let track = payload(track)?;
        let (header, _) = TkhdBox::decode(child(track, *b"tkhd")?).ok()?;
        if !header.flag_track_enabled {
            continue;
        }
        let media = payload(child(track, *b"mdia")?)?;
        let (handler, _) = HdlrBox::decode(child(media, *b"hdlr")?).ok()?;
        if handler.handler_type == HdlrBox::HANDLER_TYPE_VIDE {
            let info = payload(child(media, *b"minf")?)?;
            let table = payload(child(info, *b"stbl")?)?;
            return StsdBox::decode(child(table, *b"stsd")?)
                .ok()
                .map(|(value, _)| value);
        }
    }
    None
}

// The media element needs to choose between its software actor and the optional
// H.264 player before it hands off the response. Read only the sample description
// here. Sample tables and compressed video stay off the VM thread.
pub(super) fn has_software_video(bytes: &[u8]) -> bool {
    first_video_description(bytes).is_some_and(|description| {
        matches!(description.entries.first(), Some(SampleEntry::Vp09(_)))
    })
}

pub(super) fn open(
    bytes: &[u8],
    control: &mut impl VideoDecodeControl,
) -> Result<VideoSource, VideoError> {
    let movie = child(bytes, *b"moov").ok_or(VideoError::InvalidMp4)?;
    let (movie, _) = MoovBox::decode(movie).map_err(|_| VideoError::InvalidMp4)?;
    let track = movie
        .trak_boxes
        .into_iter()
        .find(|track| {
            track.tkhd_box.flag_track_enabled
                && track.mdia_box.hdlr_box.handler_type == HdlrBox::HANDLER_TYPE_VIDE
        })
        .ok_or(VideoError::Unsupported)?;
    let timescale = f64::from(track.mdia_box.mdhd_box.timescale.get());
    let movie_scale = f64::from(movie.mvhd_box.timescale.get());
    let offset = presentation_offset(&track, timescale, movie_scale)?;
    let duration = if movie.mvhd_box.duration > 0 {
        movie.mvhd_box.duration as f64 / movie_scale
    } else {
        track.mdia_box.mdhd_box.duration as f64 / timescale
    };
    let table = track.mdia_box.minf_box.stbl_box;
    let (count, table_bytes) = admit_sample_table(&table, bytes.len(), control)?;
    let table = SampleTableAccessor::new(table).map_err(|_| VideoError::InvalidMp4)?;
    let first = table.get_sample(NonZeroU32::MIN).ok_or(VideoError::Empty)?;
    let first_chunk = first.chunk();
    let SampleEntry::Vp09(config) = first_chunk.sample_entry() else {
        return Err(VideoError::Unsupported);
    };
    let vpcc = &config.vpcc_box;
    if vpcc.profile != 0
        || vpcc.bit_depth.get() != 8
        || config.visual.data_reference_index.get() != 1
    {
        return Err(VideoError::Unsupported);
    }
    let metadata = VideoMetadata {
        width: u32::from(config.visual.width),
        height: u32::from(config.visual.height),
        duration: (duration > 0.0).then_some(duration),
        color_space: color_space(
            vpcc.matrix_coefficients.into(),
            vpcc.colour_primaries.into(),
            vpcc.transfer_characteristics.into(),
            Some(vpcc.video_full_range_flag.get() != 0),
        ),
    };
    let frame_reserve = padded_frame_pixels(metadata.width, metadata.height)?.saturating_mul(24);
    let sample_entry = first_chunk.sample_entry_index();
    let mut packets = Vec::new();
    control.admit_retained_bytes(table_bytes + count * std::mem::size_of::<Packet>())?;
    packets
        .try_reserve_exact(count)
        .map_err(|_| VideoError::Limit)?;
    let packet_storage = packets.capacity() * std::mem::size_of::<Packet>();
    let mut retained = 0usize;
    for sample in table.samples() {
        if control.is_cancelled() {
            return Err(VideoError::Cancelled);
        }
        if sample.chunk().sample_entry_index() != sample_entry {
            return Err(VideoError::Unsupported);
        }
        let start = usize::try_from(sample.data_offset()).map_err(|_| VideoError::InvalidMp4)?;
        let size = sample.data_size() as usize;
        let end = start.checked_add(size).ok_or(VideoError::InvalidMp4)?;
        let data = bytes.get(start..end).ok_or(VideoError::InvalidMp4)?;
        retained = retained.checked_add(size).ok_or(VideoError::Limit)?;
        if retained > MAX_ENCODED_VIDEO_BYTES {
            return Err(VideoError::Limit);
        }
        control.admit_retained_bytes(
            frame_reserve
                .saturating_add(retained)
                .saturating_add(packet_storage)
                .saturating_add(table_bytes),
        )?;
        let pts = sample.timestamp() as f64 + sample.composition_time_offset().unwrap_or(0) as f64;
        packets.push(Packet {
            timestamp: pts / timescale + offset,
            invisible: false,
            bytes: data.to_vec(),
        });
    }
    drop(table);
    VideoSource::from_packets(metadata, DecoderCodec::Vp9, packets, retained, control)
}

fn admit_sample_table(
    table: &StblBox,
    input_len: usize,
    control: &mut impl VideoDecodeControl,
) -> Result<(usize, usize), VideoError> {
    // Admit the derived per-sample index before expanding compact run lengths.
    fn count_samples(mut counts: impl Iterator<Item = u32>) -> Result<usize, VideoError> {
        counts.try_fold(0usize, |total, count| {
            total
                .checked_add(count as usize)
                .filter(|&total| total <= MAX_VIDEO_PACKETS)
                .ok_or(VideoError::Limit)
        })
    }
    let count = count_samples(
        table
            .stts_box
            .entries
            .iter()
            .map(|entry| entry.sample_count),
    )?;
    if let Some(offsets) = &table.ctts_box {
        count_samples(offsets.entries.iter().map(|entry| entry.sample_count))?;
    }
    let chunks = match &table.stco_or_co64_box {
        Either::A(b)
            if b.chunk_offsets
                .iter()
                .all(|&offset| (offset as usize) <= input_len) =>
        {
            b.chunk_offsets.len()
        }
        Either::B(b)
            if b.chunk_offsets
                .iter()
                .all(|&offset| offset <= input_len as u64) =>
        {
            b.chunk_offsets.len()
        }
        _ => return Err(VideoError::InvalidMp4),
    };
    if chunks > MAX_VIDEO_PACKETS {
        return Err(VideoError::Limit);
    }
    let table_bytes = count * std::mem::size_of::<u64>()
        + chunks * std::mem::size_of::<u32>()
        + table.stts_box.entries.len() * std::mem::size_of::<(u32, u32, u64)>()
        + table.ctts_box.as_ref().map_or(0, |table| {
            table.entries.len() * std::mem::size_of::<(u32, i64)>()
        });
    control.admit_retained_bytes(table_bytes)?;
    Ok((count, table_bytes))
}

fn presentation_offset(track: &TrakBox, scale: f64, movie_scale: f64) -> Result<f64, VideoError> {
    let Some(list) = track
        .edts_box
        .as_ref()
        .and_then(|edits| edits.elst_box.as_ref())
    else {
        return Ok(0.0);
    };
    let mut offset = 0.0;
    let Some((edit, leading)) = list.entries.split_last() else {
        return Ok(offset);
    };
    for empty in leading {
        if empty.media_time != -1 {
            return Err(VideoError::Unsupported);
        }
        offset += empty.edit_duration as f64 / movie_scale;
    }
    if edit.media_time < 0 || edit.media_rate.integer != 1 || edit.media_rate.fraction != 0 {
        return Err(VideoError::Unsupported);
    }
    Ok(offset - edit.media_time as f64 / scale)
}

pub(super) fn color_space(
    matrix: u64,
    primaries: u64,
    transfer: u64,
    full_range: Option<bool>,
) -> VideoColorSpace {
    let matrix = MatrixCoefficients::from(matrix);
    let primaries = Primaries::from(primaries);
    let transfer = TransferCharacteristics::from(transfer);
    VideoColorSpace {
        matrix,
        primaries,
        transfer,
        full_range,
        profile_known: primaries != Primaries::Unknown
            || transfer != TransferCharacteristics::Unknown,
    }
}
