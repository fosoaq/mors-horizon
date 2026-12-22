//! Client-only columns: a native mod shows terrain the server has not sent (Baritone's cached chunks),
//! drawn like any column at an alpha, never sent anywhere, and replaced whole by the server's own column
//! when it arrives. They sit in the level's chunk map under a `Chunk::client_only` mark, so the renderer
//! meshes them as it does a server's; what leaves the map for any reason goes through here, so none of them
//! is kept as far terrain or announced as a client chunk.
use super::*;
use horizon_client::{
    chunk::Chunk, fast_hash::FxHashSet, section_mask::SectionMask, streaming::Streaming,
};

impl Game<'_> {
    /// For a native mod on a client of a server: shows column `(x, z)` with `sections` (per section of the
    /// level's column, from the lowest: 4,096 block states in `chunk::index` order, empty for air), drawn at
    /// `alpha` (1..=255), in place of an earlier client-only one of the same position; `None` takes it away.
    /// The server's own column is never touched: `false` says one stands there, or that no server's level is open.
    pub(in crate::game) fn native_set_client_only_column(
        &mut self,
        x: i32,
        z: i32,
        sections: Option<&[Vec<u32>]>,
        alpha: u8,
    ) -> bool {
        if self.remote.is_none() {
            return false;
        }
        let standing = self.world.chunks.get(&(x, z)).map(|c| c.client_only);
        if standing == Some(0) {
            return false;
        }
        match sections {
            Some(sections) => {
                let chunk = Chunk::client_only_column(x, z, self.world.layout(), sections, alpha);
                self.streaming.insert_remote(&mut self.world, chunk);
            }
            None if standing.is_some() => {
                self.remove_client_only_columns(&[(x, z)].into_iter().collect());
            }
            None => {}
        }
        true
    }

    /// For a native mod: the client-only columns shown now.
    pub(in crate::game) fn native_client_only_columns(&self) -> Vec<(i32, i32)> {
        self.world
            .chunks
            .iter()
            .filter(|(_, chunk)| chunk.client_only != 0)
            .map(|(&key, _)| key)
            .collect()
    }

    /// For a native mod: whether column `(x, z)` is a client-only one.
    pub(in crate::game) fn native_is_client_only(&self, x: i32, z: i32) -> bool {
        self.world
            .chunks
            .get(&(x, z))
            .is_some_and(|chunk| chunk.client_only != 0)
    }

    /// For a native mod: how far from the player, in chunks, its client-only columns reach: the fog and the
    /// view stretch to it, as they do for far terrain. 0 when it shows none.
    pub(in crate::game) fn native_set_client_only_reach(&mut self, chunks: i32) {
        self.client_only_reach = chunks.clamp(0, 64);
    }

    /// For a native mod: every client-only column draws at `alpha` (1..=255) from now on.
    pub(in crate::game) fn native_set_client_only_alpha(&mut self, alpha: u8) {
        let alpha = alpha.max(1);
        let keys = self.native_client_only_columns();
        let mask = SectionMask::below(self.world.layout().sections());
        for key in keys {
            let changed = self.world.chunks.mutate_chunk(key, |chunk| {
                (chunk.client_only != alpha).then(|| Arc::make_mut(chunk).client_only = alpha)
            });
            if changed.flatten().is_some() {
                self.world.dirty_sections.insert_column_mask(key, mask);
            }
        }
    }

    /// Takes the client-only columns `gone` out of the level: their sections leave the renderer, and nothing
    /// else hears of them (they were never a server's, so no unload event, no far terrain).
    pub(in crate::game) fn remove_client_only_columns(&mut self, gone: &FxHashSet<(i32, i32)>) {
        if gone.is_empty() {
            return;
        }
        let mut gone = gone.clone();
        let freed = Streaming::take_remote_columns(&mut self.world, &gone);
        self.streaming.forget_columns(&mut self.world, &gone);
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.remove_columns(gone.iter().copied());
        }
        horizon_client::chunk::free_columns(freed, gone.len());
        gone.clear();
    }

    /// The client-only columns among `keys`.
    pub(in crate::game) fn client_only_among<'a>(
        &self,
        keys: impl IntoIterator<Item = &'a (i32, i32)>,
    ) -> FxHashSet<(i32, i32)> {
        keys.into_iter()
            .filter(|&&(x, z)| self.native_is_client_only(x, z))
            .copied()
            .collect()
    }
}
