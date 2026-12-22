// Changed by 4rtofl from gpui 0.3.0 (Apache-2.0): see FORK.md.
use crate::{FontId, GlyphId, Pixels, PlatformTextSystem, Point, SharedString, Size, point, px};
use gpui_util::collections::{FxHashMap, FxHashSet};
use itertools::Itertools;
use smallvec::SmallVec;
use std::{
    borrow::Borrow,
    cell::RefCell,
    cmp,
    hash::{Hash, Hasher},
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use unicode_bidi::{BidiClass, bidi_class};

use super::{
    LineWrapper,
    bidi_wrap::{has_rtl, wrap_in_reading_order},
};

/// A laid out and styled line of text
#[derive(Default, Debug)]
pub struct LineLayout {
    /// The font size for this line
    pub font_size: Pixels,
    /// The width of the line
    pub width: Pixels,
    /// The ascent of the line
    pub ascent: Pixels,
    /// The descent of the line
    pub descent: Pixels,
    /// The shaped runs that make up this line
    pub runs: Vec<ShapedRun>,
    /// The length of the line in utf-8 bytes
    pub len: usize,
}

/// A run of text that has been shaped .
#[derive(Debug, Clone)]
pub struct ShapedRun {
    /// The font id for this run
    pub font_id: FontId,
    /// The glyphs that make up this run
    pub glyphs: ShapedGlyphs,
}

/// Glyphs in paint order, with the order of their source byte indices recorded.
#[derive(Clone, Debug, Default)]
pub struct ShapedGlyphs {
    glyphs: Vec<ShapedGlyph>,
    order: GlyphIndexOrder,
}

/// Order of source byte indices when visiting glyphs in paint order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum GlyphIndexOrder {
    /// The sequence is empty or all indices are equal.
    #[default]
    Constant,
    /// Indices never decrease, and at least one pair increases.
    Ascending,
    /// Indices never increase, and at least one pair decreases.
    Descending,
    /// Indices both increase and decrease.
    Unordered,
}

impl GlyphIndexOrder {
    fn between(first: usize, second: usize) -> Self {
        match first.cmp(&second) {
            cmp::Ordering::Less => Self::Ascending,
            cmp::Ordering::Equal => Self::Constant,
            cmp::Ordering::Greater => Self::Descending,
        }
    }

    fn combine(self, other: Self) -> Self {
        use GlyphIndexOrder::{Ascending, Constant, Descending, Unordered};
        match (self, other) {
            (Constant, order) | (order, Constant) => order,
            (Ascending, Ascending) => Ascending,
            (Descending, Descending) => Descending,
            (Ascending, Descending | Unordered)
            | (Descending, Ascending | Unordered)
            | (Unordered, Ascending | Descending | Unordered) => Unordered,
        }
    }
}

impl ShapedGlyphs {
    /// Reuse a glyph buffer, scanning its indices in paint order to classify their order.
    pub fn from_vec(glyphs: Vec<ShapedGlyph>) -> Self {
        let mut order = GlyphIndexOrder::Constant;
        for pair in glyphs.windows(2) {
            order = order.combine(GlyphIndexOrder::between(pair[0].index, pair[1].index));
            if order == GlyphIndexOrder::Unordered {
                break;
            }
        }
        Self { glyphs, order }
    }

    /// Create an empty sequence with room for at least `capacity` glyphs.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            glyphs: Vec::with_capacity(capacity),
            order: GlyphIndexOrder::Constant,
        }
    }

    /// Recover the glyph buffer for edits that may change its order.
    pub fn into_vec(self) -> Vec<ShapedGlyph> {
        self.glyphs
    }

    pub(crate) fn positions_mut(&mut self) -> impl Iterator<Item = &mut Point<Pixels>> {
        self.glyphs.iter_mut().map(|glyph| &mut glyph.position)
    }

    /// Append a glyph in paint order.
    pub fn push(&mut self, glyph: ShapedGlyph) {
        if let Some(last) = self.last() {
            self.order = self
                .order
                .combine(GlyphIndexOrder::between(last.index, glyph.index));
        }
        self.glyphs.push(glyph);
    }

    /// Move another sequence of glyphs onto the end of this one.
    pub fn append(&mut self, other: &mut Self) {
        if let (Some(last), Some(first)) = (self.last(), other.first()) {
            self.order = self
                .order
                .combine(GlyphIndexOrder::between(last.index, first.index));
        }
        self.order = self.order.combine(std::mem::take(&mut other.order));
        self.glyphs.append(&mut other.glyphs);
    }

    /// Move a segment's glyphs into the coordinate space of its containing line.
    pub fn translate(&mut self, text_offset: usize, x_offset: Pixels) {
        for glyph in &mut self.glyphs {
            glyph.index += text_offset;
            glyph.position.x += x_offset;
        }
    }

    fn split_at_index(&self, byte_index: usize, x_offset: Pixels) -> (Self, Self) {
        let rebase = |glyph: &ShapedGlyph| ShapedGlyph {
            index: glyph.index - byte_index,
            position: point(glyph.position.x - x_offset, glyph.position.y),
            ..*glyph
        };
        let (left, right) = match self.order {
            GlyphIndexOrder::Constant | GlyphIndexOrder::Ascending => {
                self.split_at(self.partition_point(|glyph| glyph.index < byte_index))
            }
            GlyphIndexOrder::Descending => {
                let (right, left) =
                    self.split_at(self.partition_point(|glyph| glyph.index >= byte_index));
                (left, right)
            }
            GlyphIndexOrder::Unordered => {
                let mut left = Self::default();
                let mut right = Self::default();
                for glyph in self.iter() {
                    if glyph.index < byte_index {
                        left.push(glyph.clone());
                    } else {
                        right.push(rebase(glyph));
                    }
                }
                return (left, right);
            }
        };
        let order = |slice: &[ShapedGlyph]| {
            if slice.first().map(|g| g.index) == slice.last().map(|g| g.index) {
                GlyphIndexOrder::Constant
            } else {
                self.order
            }
        };
        (
            Self {
                glyphs: left.to_vec(),
                order: order(left),
            },
            Self {
                glyphs: right.iter().map(rebase).collect(),
                order: order(right),
            },
        )
    }
}

impl std::ops::Deref for ShapedGlyphs {
    type Target = [ShapedGlyph];

    fn deref(&self) -> &Self::Target {
        &self.glyphs
    }
}

impl FromIterator<ShapedGlyph> for ShapedGlyphs {
    fn from_iter<T: IntoIterator<Item = ShapedGlyph>>(iter: T) -> Self {
        let iter = iter.into_iter();
        let mut result = Self::with_capacity(iter.size_hint().0);
        for glyph in iter {
            result.push(glyph);
        }
        result
    }
}

impl<'a> IntoIterator for &'a ShapedGlyphs {
    type Item = &'a ShapedGlyph;
    type IntoIter = std::slice::Iter<'a, ShapedGlyph>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl IntoIterator for ShapedGlyphs {
    type Item = ShapedGlyph;
    type IntoIter = std::vec::IntoIter<ShapedGlyph>;

    fn into_iter(self) -> Self::IntoIter {
        self.glyphs.into_iter()
    }
}

/// Glyphs that share a source index, with the edges of the space they take in their row.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct VisualCluster {
    /// The index of the cluster's first byte.
    pub(crate) index: usize,
    /// The index of the next cluster in the text, or the end of the row after the last one.
    pub(crate) next_index: usize,
    pub(crate) left: Pixels,
    pub(crate) right: Pixels,
    pub(crate) right_to_left: bool,
}

impl VisualCluster {
    /// Where the caret goes before the cluster.
    fn leading_edge(&self) -> Pixels {
        if self.right_to_left {
            self.right
        } else {
            self.left
        }
    }

    /// Where the caret goes after the cluster.
    fn trailing_edge(&self) -> Pixels {
        if self.right_to_left {
            self.left
        } else {
            self.right
        }
    }

    /// The caret positions at the left and at the right edge.
    fn edge_indices(&self) -> (usize, usize) {
        if self.right_to_left {
            (self.next_index, self.index)
        } else {
            (self.index, self.next_index)
        }
    }
}

/// A row of a line: the glyphs from one wrap boundary to the next, from left to right.
pub(crate) struct VisualRow<'a> {
    layout: &'a LineLayout,
    /// The text of the line, or nothing if it has no right-to-left characters.
    text: &'a str,
    start: WrapBoundary,
    end: WrapBoundary,
    /// The bytes of the line that the row holds.
    pub(crate) range: Range<usize>,
    /// Where the row starts and ends in the line before wrapping.
    x: Range<Pixels>,
}

impl VisualRow<'_> {
    /// The glyphs with their fonts, placed from the left of the row.
    pub(crate) fn glyphs(&self) -> impl Iterator<Item = (FontId, Pixels, &ShapedGlyph)> {
        let (start, end) = (self.start, self.end);
        self.layout
            .runs
            .iter()
            .enumerate()
            .skip(start.run_ix)
            .take(end.run_ix + 1 - start.run_ix)
            .flat_map(move |(run_ix, run)| {
                let from = if run_ix == start.run_ix {
                    start.glyph_ix
                } else {
                    0
                };
                let to = if run_ix == end.run_ix {
                    end.glyph_ix
                } else {
                    run.glyphs.len()
                };
                run.glyphs[from..to]
                    .iter()
                    .map(move |glyph| (run.font_id, glyph.position.x - self.x.start, glyph))
            })
    }

    pub(crate) fn width(&self) -> Pixels {
        self.x.end - self.x.start
    }

    /// The width without the white space that ends the row at its right.
    pub(crate) fn width_without_trailing_space(&self, text: &str) -> Pixels {
        let mut width = self.width();
        let mut end = self.range.end;
        for cluster in self.clusters().iter().rev() {
            let is_space = text
                .get(cluster.index..)
                .is_some_and(|rest| rest.starts_with(char::is_whitespace));
            if !is_space || cluster.right_to_left || cluster.next_index != end {
                break;
            }
            width = cluster.left;
            end = cluster.index;
        }
        // A row of nothing but spaces keeps its place.
        if width > px(0.) { width } else { self.width() }
    }

    /// The clusters of the row, the glyphs that share an index, from left to right.
    ///
    /// Glyphs don't record their direction. That of a letter or a digit is its own. That of a sign
    /// or a space is inferred from its neighbors: it runs left to right if the next character in
    /// the text is drawn on its right or the previous one on its left, and right to left if it's
    /// the other way around. One between characters of the other direction has neither, and counts
    /// as left to right. Its edges are then direction boundaries, where both positions are valid
    /// places for the caret.
    pub(crate) fn clusters(&self) -> Vec<VisualCluster> {
        let mut starts: Vec<(usize, Pixels)> = Vec::new();
        for (_, x, glyph) in self.glyphs() {
            if starts.last().is_none_or(|&(index, _)| index != glyph.index) {
                starts.push((glyph.index, x));
            }
        }
        let mut logical_order: Vec<usize> = starts.iter().map(|&(index, _)| index).collect();
        logical_order.sort_unstable();
        logical_order.dedup();
        let next_index = |index: usize| {
            let position = logical_order.partition_point(|&start| start <= index);
            logical_order
                .get(position)
                .copied()
                .unwrap_or(self.range.end)
        };
        let previous_index = |index: usize| {
            let position = logical_order.partition_point(|&start| start < index);
            position
                .checked_sub(1)
                .map(|position| logical_order[position])
        };

        (0..starts.len())
            .map(|ix| {
                let (index, left) = starts[ix];
                let right = starts.get(ix + 1).map_or(self.width(), |&(_, x)| x);
                let left_neighbor = ix.checked_sub(1).map(|ix| starts[ix].0);
                let right_neighbor = starts.get(ix + 1).map(|&(index, _)| index);
                let next = next_index(index);
                let previous = previous_index(index);
                let right_to_left = self.own_direction(index).unwrap_or_else(|| {
                    let left_to_right = right_neighbor == Some(next)
                        || (left_neighbor.is_some() && left_neighbor == previous);
                    !left_to_right
                        && (left_neighbor == Some(next)
                            || (right_neighbor.is_some() && right_neighbor == previous))
                });
                VisualCluster {
                    index,
                    next_index: next,
                    left,
                    right,
                    right_to_left,
                }
            })
            .collect()
    }

    /// Whether the character at `index` is one that runs right to left by itself, or left to right.
    fn own_direction(&self, index: usize) -> Option<bool> {
        match bidi_class(self.text.get(index..)?.chars().next()?) {
            BidiClass::R | BidiClass::AL => Some(true),
            BidiClass::L | BidiClass::EN | BidiClass::AN => Some(false),
            _ => None,
        }
    }

    /// Where the caret goes before the character at `index`: at the left of a left-to-right
    /// character and at the right of a right-to-left one.
    pub(crate) fn caret_x(&self, index: usize) -> Pixels {
        let clusters = self.clusters();
        if let Some(cluster) = clusters
            .iter()
            .filter(|cluster| cluster.index >= index)
            .min_by_key(|cluster| cluster.index)
        {
            return cluster.leading_edge();
        }
        clusters
            .iter()
            .max_by_key(|cluster| cluster.index)
            .map_or(px(0.), VisualCluster::trailing_edge)
    }

    /// The index whose caret is closest to `x`.
    pub(crate) fn closest_caret_index(&self, x: Pixels) -> usize {
        let mut closest = None;
        for cluster in self.clusters() {
            let (left_index, right_index) = cluster.edge_indices();
            for (edge, index) in [(cluster.left, left_index), (cluster.right, right_index)] {
                let distance = (edge - x).abs();
                if closest.is_none_or(|(closest_distance, _)| distance < closest_distance) {
                    closest = Some((distance, index));
                }
            }
        }
        closest.map_or(self.range.start, |(_, index)| index)
    }

    /// The index of the character at `x`, or, past an end of the row, the caret position there.
    pub(crate) fn index_at(&self, x: Pixels) -> Result<usize, usize> {
        let clusters = self.clusters();
        let (Some(first), Some(last)) = (clusters.first(), clusters.last()) else {
            return Err(self.range.start);
        };
        if x < px(0.) {
            return Err(first.edge_indices().0);
        }
        if x >= self.width() {
            return Err(last.edge_indices().1);
        }
        Ok(clusters
            .iter()
            .rev()
            .find(|cluster| cluster.left <= x)
            .unwrap_or(first)
            .index)
    }

    /// The spans that the characters in `range` take, from left to right.
    pub(crate) fn spans(&self, range: &Range<usize>) -> Vec<Range<Pixels>> {
        let mut spans: Vec<Range<Pixels>> = Vec::new();
        for cluster in self.clusters() {
            if !range.contains(&cluster.index) || cluster.left >= cluster.right {
                continue;
            }
            match spans.last_mut() {
                Some(span) if span.end == cluster.left => span.end = cluster.right,
                _ => spans.push(cluster.left..cluster.right),
            }
        }
        spans
    }
}

/// A single glyph, ready to paint.
#[derive(Clone, Debug)]
pub struct ShapedGlyph {
    /// The ID for this glyph, as determined by the text system.
    pub id: GlyphId,

    /// The position of this glyph in its containing line.
    pub position: Point<Pixels>,

    /// The index of this glyph in the original text.
    pub index: usize,

    /// Whether this glyph is an emoji
    pub is_emoji: bool,
}

impl LineLayout {
    /// Whether the glyphs, from left to right, go through the text from its start to its end, as
    /// they do without right-to-left characters.
    pub(crate) fn is_byte_ordered(&self) -> bool {
        let mut last = 0;
        self.runs.iter().all(|run| {
            let (Some(first), Some(end)) = (run.glyphs.first(), run.glyphs.last()) else {
                return true;
            };
            let follows = first.index >= last;
            last = end.index;
            follows
                && matches!(
                    run.glyphs.order,
                    GlyphIndexOrder::Constant | GlyphIndexOrder::Ascending
                )
        })
    }

    /// The rows that `boundaries` cut the line into.
    pub(crate) fn visual_rows<'a>(
        &'a self,
        text: &'a str,
        boundaries: &[WrapBoundary],
    ) -> Vec<VisualRow<'a>> {
        let line_end = WrapBoundary {
            run_ix: self.runs.len().saturating_sub(1),
            glyph_ix: self.runs.last().map_or(0, |run| run.glyphs.len()),
        };
        let mut rows = Vec::with_capacity(boundaries.len() + 1);
        let mut start = WrapBoundary {
            run_ix: 0,
            glyph_ix: 0,
        };
        let mut start_x = px(0.);
        for end in boundaries.iter().copied().map(Some).chain([None]) {
            let end_x = end.map_or(self.width, |end| {
                self.runs[end.run_ix].glyphs[end.glyph_ix].position.x
            });
            let end = end.unwrap_or(line_end);
            rows.push(VisualRow {
                layout: self,
                text,
                start,
                end,
                range: 0..self.len,
                x: start_x..end_x,
            });
            start = end;
            start_x = end_x;
        }
        // The glyph that a right-to-left row starts with is the last one of its text.
        for ix in 1..rows.len() {
            let start = rows[ix]
                .glyphs()
                .map(|(_, _, glyph)| glyph.index)
                .min()
                .unwrap_or(self.len);
            rows[ix - 1].range.end = start;
            rows[ix].range.start = start;
        }
        rows
    }

    /// The index for the character at the given x coordinate
    pub fn index_for_x(&self, x: Pixels) -> Option<usize> {
        if x >= self.width {
            None
        } else {
            for run in self.runs.iter().rev() {
                for glyph in run.glyphs.iter().rev() {
                    if glyph.position.x <= x {
                        return Some(glyph.index);
                    }
                }
            }
            Some(0)
        }
    }

    /// closest_index_for_x returns the character boundary closest to the given x coordinate
    /// (e.g. to handle aligning up/down arrow keys)
    pub fn closest_index_for_x(&self, x: Pixels) -> usize {
        let mut prev_index = 0;
        let mut prev_x = px(0.);

        for run in self.runs.iter() {
            for glyph in run.glyphs.iter() {
                if glyph.position.x >= x {
                    if glyph.position.x - x < x - prev_x {
                        return glyph.index;
                    } else {
                        return prev_index;
                    }
                }
                prev_index = glyph.index;
                prev_x = glyph.position.x;
            }
        }

        if self.len == 1 {
            if x > self.width / 2. {
                return 1;
            } else {
                return 0;
            }
        }

        self.len
    }

    /// The x position of the character at the given index
    pub fn x_for_index(&self, index: usize) -> Pixels {
        for run in &self.runs {
            for glyph in &run.glyphs {
                if glyph.index >= index {
                    return glyph.position.x;
                }
            }
        }
        self.width
    }

    /// The corresponding Font at the given index
    pub fn font_id_for_index(&self, index: usize) -> Option<FontId> {
        for run in &self.runs {
            for glyph in &run.glyphs {
                if glyph.index >= index {
                    return Some(run.font_id);
                }
            }
        }
        None
    }

    /// Split this layout at a byte index, returning `(prefix, suffix)`.
    ///
    /// - `prefix` contains glyphs for bytes `[0, byte_index)` with original positions.
    ///   Its width equals the x-advance up to the split point.
    /// - `suffix` contains glyphs for bytes `[byte_index, len)` with positions
    ///   shifted left so the first glyph starts at x=0, and byte indices rebased to 0.
    /// - `font_size`, `ascent`, and `descent` are copied to both halves.
    pub fn split_at(&self, byte_index: usize) -> (LineLayout, LineLayout) {
        let x_offset = self.x_for_index(byte_index);

        // Partition glyph runs. A single run may contribute glyphs to both halves.
        let mut left_runs = Vec::new();
        let mut right_runs = Vec::new();

        for run in &self.runs {
            let (left_glyphs, right_glyphs) = run.glyphs.split_at_index(byte_index, x_offset);

            if !left_glyphs.is_empty() {
                left_runs.push(ShapedRun {
                    font_id: run.font_id,
                    glyphs: left_glyphs,
                });
            }

            if !right_glyphs.is_empty() {
                right_runs.push(ShapedRun {
                    font_id: run.font_id,
                    glyphs: right_glyphs,
                });
            }
        }

        let left = LineLayout {
            font_size: self.font_size,
            width: x_offset,
            ascent: self.ascent,
            descent: self.descent,
            runs: left_runs,
            len: byte_index,
        };

        let right = LineLayout {
            font_size: self.font_size,
            width: self.width - x_offset,
            ascent: self.ascent,
            descent: self.descent,
            runs: right_runs,
            len: self.len - byte_index,
        };

        (left, right)
    }

    fn compute_wrap_boundaries(
        &self,
        text: &str,
        wrap_width: Pixels,
        max_lines: Option<usize>,
        scratch: &mut WrapScratch,
    ) -> SmallVec<[WrapBoundary; 1]> {
        let mut boundaries = SmallVec::new();
        let mut current_segment: Option<Range<usize>> = None;
        let mut last_candidate_ix = None;
        let mut last_candidate_x = px(0.);
        let mut last_boundary = WrapBoundary {
            run_ix: 0,
            glyph_ix: 0,
        };
        let mut last_boundary_x = px(0.);
        // Shaping can combine characters across a line break opportunity, so we ignore those
        // break opportunities that would separate them.
        let WrapScratch {
            glyph_indices,
            break_indices,
        } = scratch;
        glyph_indices.clear();
        glyph_indices.extend(
            self.runs
                .iter()
                .flat_map(|run| run.glyphs.iter().map(|glyph| glyph.index)),
        );
        break_indices.clear();
        break_indices
            .extend(LineWrapper::break_indices(text).filter(|index| glyph_indices.contains(index)));
        let mut glyphs = self
            .runs
            .iter()
            .enumerate()
            .flat_map(move |(run_ix, run)| {
                run.glyphs.iter().enumerate().map(move |(glyph_ix, glyph)| {
                    (
                        WrapBoundary { run_ix, glyph_ix },
                        glyph.index,
                        glyph.position.x,
                    )
                })
            })
            .dedup_by(|(_, previous_index, ..), (_, index, ..)| previous_index == index)
            .peekable();

        while let Some((boundary, index, x)) = glyphs.next() {
            let byte = text.as_bytes()[index];
            if byte == b'\n' {
                continue;
            }

            if byte != b' '
                && current_segment
                    .as_ref()
                    .is_none_or(|segment| !segment.contains(&index))
            {
                // Detect transitions between line-break segments rather than matching glyph
                // indices directly, to accommodate RTL text. Workaround for the lack of complete
                // UAX #9 support.
                let segment = break_indices.partition_point(|break_index| *break_index <= index);
                if current_segment.is_some() {
                    last_candidate_ix = Some(boundary);
                    last_candidate_x = x;
                }
                let start = segment
                    .checked_sub(1)
                    .and_then(|previous| break_indices.get(previous))
                    .copied()
                    .unwrap_or(0);
                let end = break_indices.get(segment).copied().unwrap_or(text.len());
                current_segment = Some(start..end);
            }

            let next_x = glyphs.peek().map_or(self.width, |(_, _, x)| *x);
            let width = next_x - last_boundary_x;

            if width > wrap_width && boundary > last_boundary {
                // When used line_clamp, we should limit the number of lines.
                if let Some(max_lines) = max_lines
                    && boundaries.len() >= max_lines.saturating_sub(1)
                {
                    break;
                }

                if let Some(last_candidate_ix) = last_candidate_ix.take() {
                    last_boundary = last_candidate_ix;
                    last_boundary_x = last_candidate_x;
                } else {
                    last_boundary = boundary;
                    last_boundary_x = x;
                }
                boundaries.push(last_boundary);
            }
        }

        boundaries
    }
}

/// A line of text that has been wrapped to fit a given width
#[derive(Default, Debug)]
pub struct WrappedLineLayout {
    /// The line layout, pre-wrapping.
    pub unwrapped_layout: Arc<LineLayout>,

    /// The boundaries at which the line was wrapped
    pub wrap_boundaries: SmallVec<[WrapBoundary; 1]>,

    /// The width of the line, if it was wrapped
    pub wrap_width: Option<Pixels>,

    /// The text of the line, if any of it runs right to left.
    pub(crate) right_to_left_text: Option<SharedString>,
}

/// A boundary at which a line was wrapped
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WrapBoundary {
    /// The index in the run just before the line was wrapped
    pub run_ix: usize,
    /// The index of the glyph just before the line was wrapped
    pub glyph_ix: usize,
}

impl WrappedLineLayout {
    /// The length of the underlying text, in utf8 bytes.
    pub fn len(&self) -> usize {
        self.unwrapped_layout.len
    }

    /// The width of this line, in pixels, whether or not it was wrapped.
    pub fn width(&self) -> Pixels {
        self.wrap_width
            .unwrap_or(Pixels::MAX)
            .min(self.unwrapped_layout.width)
    }

    /// The size of the whole wrapped text, for the given line_height.
    /// can span multiple lines if there are multiple wrap boundaries.
    pub fn size(&self, line_height: Pixels) -> Size<Pixels> {
        Size {
            width: self.width(),
            height: line_height * (self.wrap_boundaries.len() + 1),
        }
    }

    /// The ascent of a line in this layout
    pub fn ascent(&self) -> Pixels {
        self.unwrapped_layout.ascent
    }

    /// The descent of a line in this layout
    pub fn descent(&self) -> Pixels {
        self.unwrapped_layout.descent
    }

    /// The wrap boundaries in this layout
    pub fn wrap_boundaries(&self) -> &[WrapBoundary] {
        &self.wrap_boundaries
    }

    /// The font size of this layout
    pub fn font_size(&self) -> Pixels {
        self.unwrapped_layout.font_size
    }

    /// The runs in this layout, sans wrapping
    pub fn runs(&self) -> &[ShapedRun] {
        &self.unwrapped_layout.runs
    }

    /// The index corresponding to a given position in this layout for the given line height.
    ///
    /// See also [`Self::closest_index_for_position`].
    pub fn index_for_position(
        &self,
        position: Point<Pixels>,
        line_height: Pixels,
    ) -> Result<usize, usize> {
        self._index_for_position(position, line_height, false)
    }

    /// The closest index to a given position in this layout for the given line height.
    ///
    /// Closest means the character boundary closest to the given position.
    ///
    /// See also [`LineLayout::closest_index_for_x`].
    pub fn closest_index_for_position(
        &self,
        position: Point<Pixels>,
        line_height: Pixels,
    ) -> Result<usize, usize> {
        self._index_for_position(position, line_height, true)
    }

    fn _index_for_position(
        &self,
        position: Point<Pixels>,
        line_height: Pixels,
        closest: bool,
    ) -> Result<usize, usize> {
        let wrapped_line_ix = (position.y / line_height) as usize;
        if !self.is_left_to_right() {
            let rows = self.rows();
            let row = rows.get(wrapped_line_ix).ok_or(0usize)?;
            let index = row.index_at(position.x)?;
            return Ok(if closest {
                row.closest_caret_index(position.x)
            } else {
                index
            });
        }

        let wrapped_line_start_index;
        let wrapped_line_start_x;
        if wrapped_line_ix > 0 {
            let Some(line_start_boundary) = self.wrap_boundaries.get(wrapped_line_ix - 1) else {
                return Err(0);
            };
            let run = &self.unwrapped_layout.runs[line_start_boundary.run_ix];
            let glyph = &run.glyphs[line_start_boundary.glyph_ix];
            wrapped_line_start_index = glyph.index;
            wrapped_line_start_x = glyph.position.x;
        } else {
            wrapped_line_start_index = 0;
            wrapped_line_start_x = Pixels::ZERO;
        };

        let wrapped_line_end_index;
        let wrapped_line_end_x;
        if wrapped_line_ix < self.wrap_boundaries.len() {
            let next_wrap_boundary_ix = wrapped_line_ix;
            let next_wrap_boundary = self.wrap_boundaries[next_wrap_boundary_ix];
            let run = &self.unwrapped_layout.runs[next_wrap_boundary.run_ix];
            let glyph = &run.glyphs[next_wrap_boundary.glyph_ix];
            wrapped_line_end_index = glyph.index;
            wrapped_line_end_x = glyph.position.x;
        } else {
            wrapped_line_end_index = self.unwrapped_layout.len;
            wrapped_line_end_x = self.unwrapped_layout.width;
        };

        let mut position_in_unwrapped_line = position;
        position_in_unwrapped_line.x += wrapped_line_start_x;
        if position_in_unwrapped_line.x < wrapped_line_start_x {
            Err(wrapped_line_start_index)
        } else if position_in_unwrapped_line.x >= wrapped_line_end_x {
            Err(wrapped_line_end_index)
        } else {
            if closest {
                Ok(self
                    .unwrapped_layout
                    .closest_index_for_x(position_in_unwrapped_line.x))
            } else {
                // The shaper can place a trailing zero-width wrap boundary glyph slightly past
                // the line's width, so the row can extend past where `index_for_x` has glyphs.
                self.unwrapped_layout
                    .index_for_x(position_in_unwrapped_line.x)
                    .ok_or(wrapped_line_end_index)
            }
        }
    }

    pub(crate) fn rows(&self) -> Vec<VisualRow<'_>> {
        self.unwrapped_layout.visual_rows(
            self.right_to_left_text.as_deref().unwrap_or_default(),
            &self.wrap_boundaries,
        )
    }

    /// Whether the characters go from left to right through the whole line, in the order of the
    /// text. The methods about rows are for lines that don't: in those that do, a row starts at the
    /// glyph of its wrap boundary.
    pub fn is_left_to_right(&self) -> bool {
        self.right_to_left_text.is_none()
    }

    /// The bytes that each row holds and its width, from the first one down.
    pub fn row_extents(&self) -> Vec<(Range<usize>, Pixels)> {
        self.rows()
            .into_iter()
            .map(|row| (row.range.clone(), row.width()))
            .collect()
    }

    /// Where the caret goes in a row, from the row's left: at the side of the character at `index` where reading
    /// comes to it, or, at the end of the row, at the side where it leaves the last character.
    pub fn caret_x_in_row(&self, row: usize, index: usize) -> Option<Pixels> {
        self.rows().get(row).map(|row| row.caret_x(index))
    }

    /// The spans that the characters in `range` take in a row, from left to right.
    pub fn spans_in_row(&self, row: usize, range: Range<usize>) -> Vec<Range<Pixels>> {
        self.rows()
            .get(row)
            .map(|row| row.spans(&range))
            .unwrap_or_default()
    }

    /// Returns the pixel position for the given byte index.
    ///
    /// Before a right-to-left character, that is at its right.
    pub fn position_for_index(&self, index: usize, line_height: Pixels) -> Option<Point<Pixels>> {
        if !self.is_left_to_right() {
            let rows = self.rows();
            let (ix, row) = rows
                .iter()
                .enumerate()
                .find(|(_, row)| index <= row.range.end)?;
            return Some(point(row.caret_x(index), ix as f32 * line_height));
        }
        let mut line_start_ix = 0;
        let line_end_indices = self
            .wrap_boundaries
            .iter()
            .map(|wrap_boundary| {
                let run = &self.unwrapped_layout.runs[wrap_boundary.run_ix];
                let glyph = &run.glyphs[wrap_boundary.glyph_ix];
                glyph.index
            })
            .chain([self.len()])
            .enumerate();
        for (ix, line_end_ix) in line_end_indices {
            let line_y = ix as f32 * line_height;
            if index < line_start_ix {
                break;
            } else if index > line_end_ix {
                line_start_ix = line_end_ix;
                continue;
            } else {
                let line_start_x = self.unwrapped_layout.x_for_index(line_start_ix);
                let x = self.unwrapped_layout.x_for_index(index) - line_start_x;
                return Some(point(x, line_y));
            }
        }

        None
    }
}

/// Moves the layouts in `unused` that are held outside the cache into `cache`, and drops
/// the rest. The two never share a key, so only the smaller map's entries are moved.
fn keep_held_layouts<V>(
    cache: &mut FxHashMap<Arc<CacheKey>, Arc<V>>,
    unused: &mut FxHashMap<Arc<CacheKey>, Arc<V>>,
) {
    unused.retain(|_, layout| Arc::strong_count(layout) > 1);
    if unused.len() > cache.len() {
        std::mem::swap(cache, unused);
    }
    cache.extend(unused.drain());
}

pub(crate) struct LineLayoutCache {
    state: RefCell<LineLayoutCacheState>,
    wrap_scratch: RefCell<WrapScratch>,
    platform_text_system: Arc<dyn PlatformTextSystem>,
    /// Advances when [`TextSystem::add_fonts`] successfully changes the font database.
    font_generation: Arc<AtomicUsize>,
    /// Records the generation represented by both frame caches.
    cached_font_generation: AtomicUsize,
}

#[derive(Default)]
struct WrapScratch {
    glyph_indices: FxHashSet<usize>,
    break_indices: Vec<usize>,
}

#[derive(Default)]
struct LineLayoutCacheState {
    previous_frame: FrameCache,
    current_frame: FrameCache,
}

#[derive(Default)]
struct FrameCache {
    lines: FxHashMap<Arc<CacheKey>, Arc<LineLayout>>,
    wrapped_lines: FxHashMap<Arc<CacheKey>, Arc<WrappedLineLayout>>,
    used_lines: Vec<Arc<CacheKey>>,
    used_wrapped_lines: Vec<Arc<CacheKey>>,
}

#[derive(Clone, Default)]
pub(crate) struct LineLayoutIndex {
    font_generation: usize,
    lines_index: usize,
    wrapped_lines_index: usize,
}

impl LineLayoutCache {
    pub fn new(
        platform_text_system: Arc<dyn PlatformTextSystem>,
        font_generation: Arc<AtomicUsize>,
    ) -> Self {
        let cached_font_generation = font_generation.load(Ordering::Acquire);
        Self {
            state: RefCell::default(),
            wrap_scratch: RefCell::default(),
            platform_text_system,
            font_generation,
            cached_font_generation: AtomicUsize::new(cached_font_generation),
        }
    }

    pub fn layout_index(&self) -> LineLayoutIndex {
        let font_generation = self.clear_if_font_generation_changed();
        let state = self.state.borrow();
        let frame = &state.current_frame;
        LineLayoutIndex {
            font_generation,
            lines_index: frame.used_lines.len(),
            wrapped_lines_index: frame.used_wrapped_lines.len(),
        }
    }

    pub fn reuse_layouts(&self, range: Range<LineLayoutIndex>) {
        let font_generation = self.clear_if_font_generation_changed();
        if range.start.font_generation != font_generation
            || range.end.font_generation != font_generation
        {
            return;
        }
        let mut state = self.state.borrow_mut();
        let LineLayoutCacheState {
            previous_frame,
            current_frame,
        } = &mut *state;

        for key in &previous_frame.used_lines[range.start.lines_index..range.end.lines_index] {
            if let Some((key, line)) = previous_frame.lines.remove_entry(key) {
                current_frame.lines.insert(key, line);
            }
            current_frame.used_lines.push(key.clone());
        }

        for key in &previous_frame.used_wrapped_lines
            [range.start.wrapped_lines_index..range.end.wrapped_lines_index]
        {
            if let Some((key, line)) = previous_frame.wrapped_lines.remove_entry(key) {
                current_frame.wrapped_lines.insert(key, line);
            }
            current_frame.used_wrapped_lines.push(key.clone());
        }
    }

    pub fn truncate_layouts(&self, index: LineLayoutIndex) {
        let font_generation = self.clear_if_font_generation_changed();
        if index.font_generation != font_generation {
            return;
        }
        let mut state = self.state.borrow_mut();
        let current_frame = &mut state.current_frame;
        current_frame.used_lines.truncate(index.lines_index);
        current_frame
            .used_wrapped_lines
            .truncate(index.wrapped_lines_index);
    }

    pub fn finish_frame(&self) {
        let _font_generation = self.clear_if_font_generation_changed();
        let LineLayoutCacheState {
            previous_frame,
            current_frame,
        } = &mut *self.state.borrow_mut();
        std::mem::swap(previous_frame, current_frame);
        // Text that kept its measurement isn't shaped again, so the layouts it holds must
        // stay cached. Wrapped lines go first, since they hold their unwrapped lines.
        keep_held_layouts(
            &mut previous_frame.wrapped_lines,
            &mut current_frame.wrapped_lines,
        );
        keep_held_layouts(&mut previous_frame.lines, &mut current_frame.lines);
        current_frame.used_lines.clear();
        current_frame.used_wrapped_lines.clear();
    }

    #[cfg(test)]
    pub(crate) fn last_frame_wrapped_line_count(&self) -> usize {
        self.state.borrow().previous_frame.used_wrapped_lines.len()
    }

    pub fn layout_wrapped_line<Text>(
        &self,
        text: Text,
        font_size: Pixels,
        runs: &[FontRun],
        wrap_width: Option<Pixels>,
        max_lines: Option<usize>,
    ) -> Arc<WrappedLineLayout>
    where
        Text: AsRef<str>,
        SharedString: From<Text>,
    {
        let _font_generation = self.clear_if_font_generation_changed();
        let key = &CacheKeyRef {
            text: text.as_ref(),
            font_size,
            runs,
            wrap_width,
            max_lines,
            force_width: None,
        } as &dyn AsCacheKeyRef;

        let state = self.state.borrow();
        if let Some(layout) = state.current_frame.wrapped_lines.get(key) {
            return layout.clone();
        }
        drop(state);

        let mut state = self.state.borrow_mut();
        let previous_frame_entry = state.previous_frame.wrapped_lines.remove_entry(key);
        if let Some((key, layout)) = previous_frame_entry {
            state
                .current_frame
                .wrapped_lines
                .insert(key.clone(), layout.clone());
            state.current_frame.used_wrapped_lines.push(key);
            layout
        } else {
            drop(state);
            let text = SharedString::from(text);
            let unwrapped_layout = self.layout_line::<&SharedString>(&text, font_size, runs, None);
            let wrap_boundaries = if let Some(wrap_width) = wrap_width {
                unwrapped_layout.compute_wrap_boundaries(
                    text.as_ref(),
                    wrap_width,
                    max_lines,
                    &mut self.wrap_scratch.borrow_mut(),
                )
            } else {
                SmallVec::new()
            };
            let (unwrapped_layout, wrap_boundaries) = wrap_in_reading_order(
                unwrapped_layout,
                wrap_boundaries,
                text.as_ref(),
                wrap_width,
                max_lines,
            );
            let right_to_left = !unwrapped_layout.is_byte_ordered() || has_rtl(&text);
            let layout = Arc::new(WrappedLineLayout {
                unwrapped_layout,
                wrap_boundaries,
                wrap_width,
                right_to_left_text: right_to_left.then(|| text.clone()),
            });
            let key = Arc::new(CacheKey {
                text,
                font_size,
                runs: SmallVec::from(runs),
                wrap_width,
                max_lines,
                force_width: None,
            });

            let mut state = self.state.borrow_mut();
            state
                .current_frame
                .wrapped_lines
                .insert(key.clone(), layout.clone());
            state.current_frame.used_wrapped_lines.push(key);

            layout
        }
    }

    pub fn layout_line<Text>(
        &self,
        text: Text,
        font_size: Pixels,
        runs: &[FontRun],
        force_width: Option<Pixels>,
    ) -> Arc<LineLayout>
    where
        Text: AsRef<str>,
        SharedString: From<Text>,
    {
        let _font_generation = self.clear_if_font_generation_changed();
        let key = &CacheKeyRef {
            text: text.as_ref(),
            font_size,
            runs,
            wrap_width: None,
            max_lines: None,
            force_width,
        } as &dyn AsCacheKeyRef;

        let state = self.state.borrow();
        if let Some(layout) = state.current_frame.lines.get(key) {
            return layout.clone();
        }
        drop(state);

        let mut state = self.state.borrow_mut();
        let LineLayoutCacheState {
            previous_frame,
            current_frame,
        } = &mut *state;
        if let Some((key, layout)) = previous_frame.lines.remove_entry(key) {
            current_frame.lines.insert(key.clone(), layout.clone());
            current_frame.used_lines.push(key);
            layout
        } else {
            let text = SharedString::from(text);
            let mut layout = self
                .platform_text_system
                .layout_line(&text, font_size, runs);

            if let Some(force_width) = force_width {
                apply_force_width_to_layout(&mut layout, force_width);
            }

            let key = Arc::new(CacheKey {
                text,
                font_size,
                runs: SmallVec::from(runs),
                wrap_width: None,
                max_lines: None,
                force_width,
            });
            let layout = Arc::new(layout);
            current_frame.lines.insert(key.clone(), layout.clone());
            current_frame.used_lines.push(key);
            layout
        }
    }

    fn clear_if_font_generation_changed(&self) -> usize {
        let font_generation = self.font_generation.load(Ordering::Acquire);
        if self.cached_font_generation.load(Ordering::Acquire) == font_generation {
            return font_generation;
        }

        let mut state = self.state.borrow_mut();
        if self.cached_font_generation.load(Ordering::Acquire) == font_generation {
            return font_generation;
        }

        *state = LineLayoutCacheState::default();
        self.cached_font_generation
            .store(font_generation, Ordering::Release);
        font_generation
    }
}

// Combining marks (e.g. Thai vowel signs, Arabic diacritics) are shaped by
// HarfBuzz at the same x position as their base character. The force-width
// loop must not advance the cell counter for these zero-advance glyphs,
// otherwise they get displaced into the next cell. We detect them by checking
// whether shaped x has advanced by at least half a cell beyond the last base.
fn apply_force_width_to_layout(layout: &mut LineLayout, force_width: Pixels) {
    let mut glyph_pos: usize = 0;
    // NEG_INFINITY ensures the first glyph is always classified as a base.
    let mut last_base_shaped_x = px(f32::NEG_INFINITY);
    let mut last_base_actual_x = px(0.);

    for run in layout.runs.iter_mut() {
        for position in run.glyphs.positions_mut() {
            let shaped_x = position.x;

            if shaped_x > last_base_shaped_x + force_width * 0.5 {
                let forced_x = glyph_pos * force_width;
                if (shaped_x - forced_x).abs() > px(1.) {
                    position.x = forced_x;
                }
                last_base_shaped_x = shaped_x;
                last_base_actual_x = position.x;
                glyph_pos += 1;
            } else {
                position.x = last_base_actual_x + (shaped_x - last_base_shaped_x);
            }
        }
    }
}

/// A run of text with a single font.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
#[expect(missing_docs)]
pub struct FontRun {
    pub len: usize,
    pub font_id: FontId,
}

trait AsCacheKeyRef {
    fn as_cache_key_ref(&self) -> CacheKeyRef<'_>;
}

#[derive(Clone, Debug, Eq)]
struct CacheKey {
    text: SharedString,
    font_size: Pixels,
    runs: SmallVec<[FontRun; 1]>,
    wrap_width: Option<Pixels>,
    max_lines: Option<usize>,
    force_width: Option<Pixels>,
}

#[derive(Copy, Clone, PartialEq, Eq, Hash)]
struct CacheKeyRef<'a> {
    text: &'a str,
    font_size: Pixels,
    runs: &'a [FontRun],
    wrap_width: Option<Pixels>,
    max_lines: Option<usize>,
    force_width: Option<Pixels>,
}

impl PartialEq for dyn AsCacheKeyRef + '_ {
    fn eq(&self, other: &dyn AsCacheKeyRef) -> bool {
        self.as_cache_key_ref() == other.as_cache_key_ref()
    }
}

impl Eq for dyn AsCacheKeyRef + '_ {}

impl Hash for dyn AsCacheKeyRef + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_cache_key_ref().hash(state)
    }
}

impl AsCacheKeyRef for CacheKey {
    fn as_cache_key_ref(&self) -> CacheKeyRef<'_> {
        CacheKeyRef {
            text: &self.text,
            font_size: self.font_size,
            runs: self.runs.as_slice(),
            wrap_width: self.wrap_width,
            max_lines: self.max_lines,
            force_width: self.force_width,
        }
    }
}

impl PartialEq for CacheKey {
    fn eq(&self, other: &Self) -> bool {
        self.as_cache_key_ref().eq(&other.as_cache_key_ref())
    }
}

impl Hash for CacheKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_cache_key_ref().hash(state);
    }
}

impl<'a> Borrow<dyn AsCacheKeyRef + 'a> for Arc<CacheKey> {
    fn borrow(&self) -> &(dyn AsCacheKeyRef + 'a) {
        self.as_ref() as &dyn AsCacheKeyRef
    }
}

impl AsCacheKeyRef for CacheKeyRef<'_> {
    fn as_cache_key_ref(&self) -> CacheKeyRef<'_> {
        *self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Bounds, DevicePixels, Font, FontMetrics, GlyphId, NoopTextSystem, RenderGlyphParams,
        TextRenderingMode, TextRun, TextSystem, WindowTextSystem, font,
    };
    use std::borrow::Cow;

    #[test]
    fn shape_line_shares_its_text_with_the_layout_cache() {
        let text_system =
            WindowTextSystem::new(Arc::new(TextSystem::new(Arc::new(NoopTextSystem::new()))));
        // Long enough to be stored on the heap rather than inline.
        let text = SharedString::from("let value = compute_something(argument_one, argument_two);");
        let runs = [TextRun {
            len: text.len(),
            font: font(".ZedMono"),
            ..Default::default()
        }];

        text_system.shape_line(text.clone(), px(14.), &runs, None);
        let state = text_system.line_layout_cache.state.borrow();
        let (key, _) = state.current_frame.lines.iter().next().unwrap();
        assert_eq!(key.text.as_ptr(), text.as_ptr());
    }

    #[test]
    fn layouts_held_outside_the_cache_outlive_frames_that_dont_use_them() {
        let text_system =
            WindowTextSystem::new(Arc::new(TextSystem::new(Arc::new(NoopTextSystem::new()))));
        let shape = |text: &'static str| {
            let runs = [TextRun {
                len: text.len(),
                font: font(".ZedMono"),
                ..Default::default()
            }];
            text_system
                .shape_text(text.into(), px(14.), &runs, Some(px(100.)), None)
                .unwrap()
                .remove(0)
                .layout
        };

        let held = shape("held");
        let dropped = Arc::downgrade(&shape("dropped").unwrapped_layout);
        for _ in 0..3 {
            text_system.finish_frame();
        }

        assert!(Arc::ptr_eq(&shape("held"), &held));
        assert!(dropped.upgrade().is_none());
    }

    fn glyph_at(x: f32, index: usize) -> ShapedGlyph {
        ShapedGlyph {
            id: GlyphId(0),
            position: point(px(x), px(0.)),
            index,
            is_emoji: false,
        }
    }

    #[test]
    fn split_preserves_glyph_order_across_run_joins() {
        for indices in [
            [1, 1, 1, 1],
            [0, 0, 2, 3],
            [3, 1, 1, 0],
            [1, 3, 0, 2],
            [0, 2, 1, 0],
        ] {
            let source: Vec<_> = indices
                .iter()
                .enumerate()
                .map(|(x, &index)| glyph_at(x as f32, index))
                .collect();
            for join in 0..=source.len() {
                let mut glyphs = ShapedGlyphs::from_vec(source[..join].to_vec());
                let mut suffix = source[join..].iter().cloned().collect();
                glyphs.append(&mut suffix);
                assert_eq!(glyphs.order, ShapedGlyphs::from_vec(source.clone()).order);
                assert_eq!(suffix.order, GlyphIndexOrder::Constant);
                for split in 0..=4 {
                    let (left, right) = glyphs.split_at_index(split, px(10.));
                    for (half, is_right) in [(left, false), (right, true)] {
                        assert_eq!(half.order, ShapedGlyphs::from_vec(half.to_vec()).order);
                        let actual = half.iter().map(|g| (g.index, g.position.x));
                        let expected = source
                            .iter()
                            .filter(|g| (g.index >= split) == is_right)
                            .map(|g| {
                                if is_right {
                                    (g.index - split, g.position.x - px(10.))
                                } else {
                                    (g.index, g.position.x)
                                }
                            });
                        assert!(
                            actual.eq(expected),
                            "indices={indices:?}, join={join}, split={split}"
                        );
                    }
                }
            }
        }
    }

    fn make_layout(glyphs: Vec<ShapedGlyph>) -> LineLayout {
        LineLayout {
            font_size: px(16.),
            width: px(100.),
            ascent: px(12.),
            descent: px(4.),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                glyphs: ShapedGlyphs::from_vec(glyphs),
            }],
            len: 0,
        }
    }

    fn glyph_x_positions(layout: &LineLayout) -> Vec<f32> {
        layout.runs[0]
            .glyphs
            .iter()
            .map(|g| f32::from(g.position.x))
            .collect()
    }

    #[test]
    fn test_wrap_preserves_shaped_clusters() {
        let mut layout = make_layout(vec![
            glyph_at(0., 0),
            glyph_at(5., 0),
            glyph_at(10., 3),
            glyph_at(15., 3),
        ]);
        layout.width = px(20.);
        layout.len = "你好".len();
        assert_eq!(
            layout
                .compute_wrap_boundaries("你好", px(15.), None, &mut WrapScratch::default())
                .as_slice(),
            &[WrapBoundary {
                run_ix: 0,
                glyph_ix: 2
            }],
        );

        let mut layout = make_layout(vec![glyph_at(0., 0), glyph_at(10., 0)]);
        layout.width = px(20.);
        layout.len = 1;
        assert!(
            layout
                .compute_wrap_boundaries("a", px(10.), None, &mut WrapScratch::default())
                .is_empty()
        );
    }

    /// Shapes each character as one glyph and lays the line out right to left, as a platform text
    /// system lays out a paragraph that holds only right-to-left characters: the text's last
    /// character is leftmost.
    struct RightToLeftTextSystem(NoopTextSystem);

    impl PlatformTextSystem for RightToLeftTextSystem {
        fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> anyhow::Result<()> {
            self.0.add_fonts(fonts)
        }
        fn all_font_names(&self) -> Vec<String> {
            self.0.all_font_names()
        }
        fn font_id(&self, descriptor: &Font) -> anyhow::Result<FontId> {
            self.0.font_id(descriptor)
        }
        fn font_metrics(&self, font_id: FontId) -> FontMetrics {
            self.0.font_metrics(font_id)
        }
        fn typographic_bounds(
            &self,
            font_id: FontId,
            glyph_id: GlyphId,
        ) -> anyhow::Result<Bounds<f32>> {
            self.0.typographic_bounds(font_id, glyph_id)
        }
        fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> anyhow::Result<Size<f32>> {
            self.0.advance(font_id, glyph_id)
        }
        fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
            self.0.glyph_for_char(font_id, ch)
        }
        fn glyph_raster_bounds(
            &self,
            params: &RenderGlyphParams,
        ) -> anyhow::Result<Bounds<DevicePixels>> {
            self.0.glyph_raster_bounds(params)
        }
        fn rasterize_glyph(
            &self,
            params: &RenderGlyphParams,
            raster_bounds: Bounds<DevicePixels>,
        ) -> anyhow::Result<(Size<DevicePixels>, Vec<u8>)> {
            self.0.rasterize_glyph(params, raster_bounds)
        }
        fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
            let mut layout = self.0.layout_line(text, font_size, runs);
            for run in &mut layout.runs {
                let mut glyphs = std::mem::take(&mut run.glyphs).into_vec();
                let indices: Vec<usize> = glyphs.iter().rev().map(|glyph| glyph.index).collect();
                for (glyph, index) in glyphs.iter_mut().zip(indices) {
                    glyph.index = index;
                }
                run.glyphs = ShapedGlyphs::from_vec(glyphs);
            }
            layout
        }
        fn recommended_rendering_mode(
            &self,
            font_id: FontId,
            font_size: Pixels,
        ) -> TextRenderingMode {
            self.0.recommended_rendering_mode(font_id, font_size)
        }
    }

    /// Wraps `text` in a 10 px font, where `RightToLeftTextSystem` makes each glyph 6 px wide.
    fn wrap_right_to_left(
        text: &str,
        wrap_width: Pixels,
        max_lines: Option<usize>,
    ) -> Arc<WrappedLineLayout> {
        let runs = [FontRun {
            len: text.len(),
            font_id: FontId(1),
        }];
        let cache = LineLayoutCache::new(
            Arc::new(RightToLeftTextSystem(NoopTextSystem::new())),
            Arc::default(),
        );
        cache.layout_wrapped_line(text, px(10.), &runs, Some(wrap_width), max_lines)
    }

    /// The lowest and highest text index among the glyphs painted on each wrapped row.
    fn row_index_ranges(layout: &WrappedLineLayout) -> Vec<(usize, usize)> {
        let mut boundaries = layout.wrap_boundaries.iter().peekable();
        let mut rows = vec![(usize::MAX, 0)];
        for (run_ix, run) in layout.unwrapped_layout.runs.iter().enumerate() {
            for (glyph_ix, glyph) in run.glyphs.iter().enumerate() {
                if boundaries
                    .next_if_eq(&&WrapBoundary { run_ix, glyph_ix })
                    .is_some()
                {
                    rows.push((usize::MAX, 0));
                }
                let row = rows.last_mut().unwrap();
                row.0 = row.0.min(glyph.index);
                row.1 = row.1.max(glyph.index);
            }
        }
        rows
    }

    /// A right-to-left paragraph reads from its first row down: the first row holds the opening
    /// words, as in a browser. Platform text systems return the line in display order, where the
    /// opening words are rightmost, so cutting it from the left used to put the closing words
    /// on the first row (zed-industries/gpui#438).
    #[test]
    fn test_wrap_right_to_left_text() {
        // "אבג דהו": each Hebrew letter takes two bytes, so "אבג " is bytes 0..7 and "דהו" is
        // bytes 7..13. Only "דהו" and "אבג" fit on a row together with the space.
        let layout = wrap_right_to_left("אבג דהו", px(30.), None);
        assert_eq!(row_index_ranges(&layout), [(0, 6), (7, 11)]);

        // The rows lie end to end, so painting and hit testing see one line. The space that
        // ends the first row is displayed first and takes no room, so "אבג" starts at 0.
        let positions: Vec<f32> = layout
            .unwrapped_layout
            .runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .map(|glyph| f32::from(glyph.position.x))
            .collect();
        assert_eq!(positions, [0., 0., 6., 12., 18., 24., 30.]);
        assert_eq!(layout.unwrapped_layout.width, px(36.));
    }

    #[test]
    fn test_wrap_right_to_left_text_in_reading_order_across_many_rows() {
        // Five words of four letters, 9 bytes each with its space: two words fit on a row of 60 px.
        let text = "אבגד הוזח טיכל מנסע פצקר";
        let rows = row_index_ranges(&wrap_right_to_left(text, px(60.), None));
        assert_eq!(rows, [(0, 17), (18, 35), (36, 42)]);
    }

    #[test]
    fn test_wrap_right_to_left_text_keeps_the_rest_on_the_last_row_of_a_line_clamp() {
        let text = "אבגד הוזח טיכל מנסע פצקר";
        let rows = row_index_ranges(&wrap_right_to_left(text, px(60.), Some(2)));
        assert_eq!(rows, [(0, 17), (18, 42)]);
    }

    #[test]
    fn test_hit_testing_right_to_left_text_finds_the_row_a_click_is_on() {
        let line_height = px(10.);
        let layout = wrap_right_to_left("אבג דהו", px(30.), None);

        // The first row holds "אבג " (bytes 0..7), the second "דהו" (bytes 7..13). The end of the
        // text, index 13, is the closest index to a click past the last glyph.
        for x in 0..18 {
            let first_row = point(px(x as f32), px(5.));
            let second_row = point(px(x as f32), px(15.));
            for (position, rows) in [(first_row, 0..=6), (second_row, 7..=13)] {
                let index = layout
                    .index_for_position(position, line_height)
                    .expect("the click is on the text");
                assert!(
                    rows.contains(&index),
                    "{position:?} is on {rows:?}: {index}"
                );
            }
        }
        // The first row ends at its left, at index 7, where the second row starts.
        for x in 0..18 {
            let first_row = point(px(x as f32), px(5.));
            let second_row = point(px(x as f32), px(15.));
            for (position, rows) in [(first_row, 0..=7), (second_row, 7..=13)] {
                let index = layout
                    .closest_index_for_position(position, line_height)
                    .expect("the click is on the text");
                assert!(
                    rows.contains(&index),
                    "{position:?} is on {rows:?}: {index}"
                );
            }
        }
    }

    #[test]
    fn a_caret_in_right_to_left_text_goes_to_the_left() {
        // "אבג " on the first row and "דהו" on the second, 6 px a letter.
        let layout = wrap_right_to_left("אבג דהו", px(30.), None);
        assert!(!layout.is_left_to_right());
        assert_eq!(layout.row_extents(), [(0..7, px(18.)), (7..13, px(18.))]);
        let carets = |row: usize, indices: &[usize]| -> Vec<f32> {
            indices
                .iter()
                .map(|&index| f32::from(layout.caret_x_in_row(row, index).unwrap()))
                .collect()
        };
        assert_eq!(carets(0, &[0, 2, 4, 6]), [18., 12., 6., 0.]);
        assert_eq!(carets(1, &[7, 9, 11, 13]), [18., 12., 6., 0.]);
        assert_eq!(layout.caret_x_in_row(2, 0), None);

        let line_height = px(10.);
        assert_eq!(
            layout.position_for_index(9, line_height),
            Some(point(px(12.), px(10.)))
        );
        for (x, index) in [(17., 7), (13., 9), (1., 13)] {
            assert_eq!(
                layout.closest_index_for_position(point(px(x), px(15.)), line_height),
                Ok(index),
                "a click at {x}"
            );
        }
        // Past the ends of the row.
        assert_eq!(
            layout.closest_index_for_position(point(px(25.), px(15.)), line_height),
            Err(7)
        );
        assert_eq!(
            layout.closest_index_for_position(point(px(-5.), px(15.)), line_height),
            Err(13)
        );
    }

    /// Nothing is next to a lone letter to tell its direction by.
    #[test]
    fn a_caret_after_the_first_right_to_left_letter_is_at_its_left() {
        let layout = wrap_right_to_left("א", px(30.), None);
        assert!(!layout.is_left_to_right());
        assert_eq!(layout.caret_x_in_row(0, 0), Some(px(6.)));
        assert_eq!(layout.caret_x_in_row(0, 2), Some(px(0.)));

        let layout = wrap_right_to_left("a", px(30.), None);
        assert!(layout.is_left_to_right());
        assert_eq!(layout.caret_x_in_row(0, 0), Some(px(0.)));
        assert_eq!(layout.caret_x_in_row(0, 1), Some(px(6.)));
    }

    #[test]
    fn a_range_across_directions_takes_a_span_on_each_side() {
        // "ab אבג 12" in a left-to-right paragraph displays as "ab 12 גבא".
        let text = "ab אבג 12";
        let display = [0, 1, 2, 10, 11, 9, 7, 5, 3];
        let mut layout = make_layout(
            display
                .iter()
                .enumerate()
                .map(|(column, &index)| glyph_at(column as f32 * 10., index))
                .collect(),
        );
        layout.width = px(90.);
        layout.len = text.len();
        assert!(!layout.is_byte_ordered());
        let rows = layout.visual_rows(text, &[]);
        let row = &rows[0];
        let directions: Vec<bool> = row
            .clusters()
            .iter()
            .map(|cluster| cluster.right_to_left)
            .collect();
        assert_eq!(
            directions,
            [false, false, false, false, false, true, true, true, true]
        );
        // "b א": the "א" is at the end of the row.
        assert_eq!(row.spans(&(1..5)), [px(10.)..px(30.), px(80.)..px(90.)]);
        assert_eq!(row.spans(&(0..text.len())), [px(0.)..px(90.)]);
        assert_eq!(row.caret_x(3), px(90.));
        assert_eq!(row.caret_x(5), px(80.));
        // After "2", the last character of the text.
        assert_eq!(row.caret_x(text.len()), px(50.));
    }

    #[test]
    fn test_wrap_ignores_breaks_inside_shaped_clusters() {
        let text = "x a-bcde";
        let mut layout = make_layout(
            [0, 1, 2, 5, 6, 7]
                .into_iter()
                .map(|index| glyph_at(index as f32 * 10., index))
                .collect(),
        );
        layout.width = px(80.);
        layout.len = text.len();
        assert_eq!(
            layout
                .compute_wrap_boundaries(text, px(60.), None, &mut WrapScratch::default())
                .as_slice(),
            &[WrapBoundary {
                run_ix: 0,
                glyph_ix: 2
            }],
        );
    }

    #[test]
    fn test_force_width_latin_unchanged() {
        let cell_width = px(8.);
        let mut layout = make_layout(vec![glyph_at(0., 0), glyph_at(8., 1), glyph_at(16., 2)]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0., 8., 16.]);
    }

    #[test]
    fn test_force_width_combining_marks_not_advanced() {
        let cell_width = px(8.);
        // Simulates Thai "กี" — base consonant at x=0, combining vowel also at x=0
        let mut layout = make_layout(vec![
            glyph_at(0., 0), // ก (base)
            glyph_at(0., 3), // ี (combining mark, same x)
        ]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0., 0.]);
    }

    #[test]
    fn test_force_width_base_after_combining_mark() {
        let cell_width = px(8.);
        let mut layout = make_layout(vec![glyph_at(0., 0), glyph_at(0., 3), glyph_at(8., 6)]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0., 0., 8.]);
    }

    #[test]
    fn test_force_width_multiple_combining_marks() {
        let cell_width = px(8.);
        // Simulates "ก้" — base + vowel + tone mark (two combining marks stacked)
        let mut layout = make_layout(vec![
            glyph_at(0., 0), // ก (base)
            glyph_at(0., 3), // vowel (combining)
            glyph_at(0., 6), // tone mark (combining)
            glyph_at(8., 9), // next base
        ]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0., 0., 0., 8.]);
    }

    #[test]
    fn test_force_width_corrects_drifted_base_positions() {
        let cell_width = px(8.);
        // Font metrics don't perfectly match cell grid — glyphs drift >1px from cell boundary
        let mut layout = make_layout(vec![
            glyph_at(0.5, 0),  // within 1px tolerance, kept as-is
            glyph_at(10.2, 1), // >1px off from 8.0, corrected
            glyph_at(19.8, 2), // >1px off from 16.0, corrected
        ]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0.5, 8., 16.]);
    }

    #[test]
    fn test_force_width_combining_mark_after_within_tolerance_base() {
        let cell_width = px(8.);
        // Base glyph is within 1px of grid so it keeps its shaped position.
        // The combining mark must align to the base's actual position, not the grid slot.
        let mut layout = make_layout(vec![glyph_at(0.5, 0), glyph_at(0.5, 3)]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0.5, 0.5]);
    }

    #[test]
    fn test_wrap_ignores_the_sign_of_a_zero_wrap_width_in_the_cache() {
        let runs = [FontRun {
            len: 2,
            font_id: FontId(1),
        }];

        let cold_cache = LineLayoutCache::new(Arc::new(NoopTextSystem::new()), Arc::default());
        let cold = cold_cache.layout_wrapped_line("ab", px(0.), &runs, Some(px(0.)), None);

        let warm_cache = LineLayoutCache::new(Arc::new(NoopTextSystem::new()), Arc::default());
        warm_cache.layout_wrapped_line("ab", px(0.), &runs, Some(-px(0.)), None);
        let warm = warm_cache.layout_wrapped_line("ab", px(0.), &runs, Some(px(0.)), None);

        assert_eq!(warm.wrap_boundaries, cold.wrap_boundaries);
    }

    #[test]
    fn test_wrap_cache_distinguishes_max_lines() {
        let text = "one two three four five six";
        let runs = [FontRun {
            len: text.len(),
            font_id: FontId(1),
        }];
        let cache = LineLayoutCache::new(Arc::new(NoopTextSystem::new()), Arc::default());

        let unclamped = cache.layout_wrapped_line(text, px(14.), &runs, Some(px(50.)), None);
        assert!(unclamped.wrap_boundaries.len() > 1);

        let clamped = cache.layout_wrapped_line(text, px(14.), &runs, Some(px(50.)), Some(1));
        assert!(clamped.wrap_boundaries.is_empty());
    }
}
