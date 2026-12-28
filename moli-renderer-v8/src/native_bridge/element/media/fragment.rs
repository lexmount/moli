use percent_encoding::percent_decode_str;

// Media Fragments URI 1.0, sections 4.2.1 and 6.2. Split the dimensions
// before decoding their names and values. The last valid time range wins.
pub(super) fn playback_start(current_src: &str) -> Option<f64> {
    let (_, fragment) = current_src.split_once('#')?;
    let start = fragment.rsplit('&').find_map(|dimension| {
        let (name, value) = dimension.split_once('=')?;
        if !percent_decode_str(name).eq(*b"t") {
            return None;
        }
        let value = percent_decode_str(value).decode_utf8().ok()?;
        let range = value.strip_prefix("npt:").unwrap_or(&value);
        let Some((start, end)) = range.split_once(',') else {
            return normal_play_time(range);
        };
        let start = if start.is_empty() {
            0.0
        } else {
            normal_play_time(start)?
        };
        (start < normal_play_time(end)?).then_some(start)
    })?;
    (start > 0.0).then_some(start)
}

// Seconds may stand alone or be the last field of MM:SS or HH:MM:SS.
fn normal_play_time(value: &str) -> Option<f64> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let clock_field = |s: &str| s.len() == 2 && digits(s) && s.as_bytes()[0] < b'6';
    let mut fields = value.rsplit(':');
    let seconds = fields.next()?;
    let (whole, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    if !digits(whole) || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut time = seconds.parse::<f64>().ok()?;
    if let Some(minutes) = fields.next() {
        if !clock_field(minutes) || !clock_field(whole) {
            return None;
        }
        time += minutes.parse::<f64>().ok()? * 60.0;
        if let Some(hours) = fields.next() {
            if !digits(hours) || fields.next().is_some() {
                return None;
            }
            time += hours.parse::<f64>().ok()? * 3600.0;
        }
    }
    time.is_finite().then_some(time)
}

#[cfg(test)]
mod tests {
    use super::playback_start;

    #[test]
    fn media_fragment_uses_the_last_valid_temporal_dimension() {
        for (fragment, start) in [
            ("t=4,7", 4.0),
            ("u=12&%74=%6Ept%3A3.5", 3.5),
            ("t=2&t=01:02.25&t=3,1", 62.25),
            ("t=npt:1:02:03.75,02:00:00", 3723.75),
            ("t=90.&x=t%3D2", 90.0),
        ] {
            assert_eq!(
                playback_start(&format!("video#{fragment}")),
                Some(start),
                "{fragment}"
            );
        }
    }

    #[test]
    fn media_fragment_skips_zero_positions_and_malformed_ranges() {
        for fragment in [
            "t=3&t=0",
            "t=3&t=,4",
            "t=4,4",
            "t=4,",
            "t=4,bad",
            "t=1,2,3",
            "t=1:02",
            "t=00:60",
            "t=01:60:00",
            "t=1:01:02:03",
            "t=1e2",
            "t=-1",
            "t=.5",
            "t=NaN",
            "t=1%26t=2",
            "t%3D3",
            "t=%ff",
        ] {
            assert_eq!(
                playback_start(&format!("video?t=3#{fragment}")),
                None,
                "{fragment}"
            );
        }
    }
}
