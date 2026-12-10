//! Immutable measured results shared by visual publications of one layout.

use std::{collections::HashMap, fmt::Debug, hash::Hash, mem::size_of, sync::Arc};

use crate::{LayoutResolvedGridTrackList, LayoutResolvedGridTracks, LayoutWorld};

pub(super) struct MeasuredGridTracks {
    pub(super) tracks: Arc<LayoutResolvedGridTracks>,
    pub(super) effective_zoom: f32,
}

pub(crate) struct NumericLayoutResult<N> {
    pub(super) grid_tracks: HashMap<N, MeasuredGridTracks>,
    estimated_bytes: usize,
}

impl<N: Copy + Debug + Eq + Hash> NumericLayoutResult<N> {
    pub(crate) fn from_measured_world(world: &LayoutWorld<N>) -> Option<Arc<Self>> {
        if world.grid_layout_outputs.is_empty() {
            return None;
        }

        // Use the measured principal box mapping. The resulting keys do not
        // depend on the dense box indices of any later visual projection.
        let grid_tracks: HashMap<_, _> = world
            .source_mapping
            .iter()
            .filter_map(|(&source, &id)| {
                let tracks = world
                    .grid_layout_outputs
                    .get(&id)?
                    .resolved_tracks
                    .clone()?;
                Some((
                    source,
                    MeasuredGridTracks {
                        tracks,
                        effective_zoom: world.boxes[id].style.effective_zoom(),
                    },
                ))
            })
            .collect();
        if grid_tracks.is_empty() {
            return None;
        }

        let entries = size_of::<(N, MeasuredGridTracks)>().saturating_mul(grid_tracks.capacity());
        let estimated_bytes =
            grid_tracks
                .values()
                .fold(size_of::<Self>().saturating_add(entries), |bytes, grid| {
                    bytes
                        .saturating_add(size_of::<LayoutResolvedGridTracks>())
                        .saturating_add(track_storage_bytes(&grid.tracks.rows))
                        .saturating_add(track_storage_bytes(&grid.tracks.columns))
                });
        Some(Arc::new(Self {
            grid_tracks,
            estimated_bytes,
        }))
    }

    pub(super) const fn estimated_bytes(&self) -> usize {
        self.estimated_bytes
    }
}

fn track_storage_bytes(list: &LayoutResolvedGridTrackList) -> usize {
    let sizes = size_of::<f32>().saturating_mul(list.used_track_sizes.capacity());
    let lines = size_of::<Vec<style::Atom>>().saturating_mul(list.explicit_line_names.capacity());
    list.explicit_line_names
        .iter()
        .fold(sizes.saturating_add(lines), |bytes, names| {
            let atoms = size_of::<style::Atom>().saturating_mul(names.capacity());
            names
                .iter()
                .fold(bytes.saturating_add(atoms), |bytes, name| {
                    bytes.saturating_add(name.len())
                })
        })
}
