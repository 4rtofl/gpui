// Added by 4rtofl to gpui 0.3.0 (Apache-2.0): see FORK.md.
//! Wrapping right-to-left and mixed-direction text in reading order.
//!
//! A platform text system shapes a whole paragraph as one line with its glyphs in display
//! order: a paragraph that opens with Arabic is laid out right to left, its opening at the right
//! end. `LineLayout::compute_wrap_boundaries` cuts that line into rows from left to right, so
//! the opening lands on the last row and the closing punctuation opens the first one.
//!
//! Lines are broken in reading order instead (UAX #9 section 3.4): each row takes the next
//! stretch of text that fits, at the line break opportunities of UAX #14, measured by the
//! advances of its glyphs, and keeps those glyphs in the order the whole paragraph displays them.
//! Taking the glyphs of a stretch of text in the paragraph's display order is the same as
//! reordering the stretch on its own with the paragraph's embedding levels (rule L2), so every
//! row reads as it should without shaping it again.
//!
//! The rows are laid end to end in one line, each row's glyphs contiguous, so a wrapped layout
//! keeps its shape: a row is the glyphs between two wrap boundaries. Text without right-to-left
//! characters is left as `compute_wrap_boundaries` wraps it.

use super::{LineLayout, LineWrapper, ShapedRun, WrapBoundary};
use crate::{Pixels, px};
use smallvec::SmallVec;
use std::sync::Arc;

/// Rewraps `layout`, which `compute_wrap_boundaries` wrapped at `boundaries`, in reading order
/// when `text` holds right-to-left characters.
pub(super) fn wrap_in_reading_order(
    layout: Arc<LineLayout>,
    boundaries: SmallVec<[WrapBoundary; 1]>,
    text: &str,
    wrap_width: Option<Pixels>,
    max_lines: Option<usize>,
) -> (Arc<LineLayout>, SmallVec<[WrapBoundary; 1]>) {
    match wrap_width {
        Some(wrap_width) if !boundaries.is_empty() && has_rtl(text) => {
            let (layout, boundaries) = rewrap(&layout, text, wrap_width, max_lines);
            (Arc::new(layout), boundaries)
        }
        _ => (layout, boundaries),
    }
}

/// Whether `text` holds characters written right to left: Hebrew, Arabic, Syriac, Thaana, N'Ko
/// and the other scripts of their blocks, their presentation forms, or an explicit right-to-left
/// mark or embedding.
pub(super) fn has_rtl(text: &str) -> bool {
    !text.is_ascii()
        && text.chars().any(|c| {
            matches!(
                c,
                '\u{0590}'..='\u{08FF}'
                    | '\u{200F}'
                    | '\u{202B}'
                    | '\u{202E}'
                    | '\u{2067}'
                    | '\u{FB1D}'..='\u{FDFF}'
                    | '\u{FE70}'..='\u{FEFF}'
                    | '\u{10800}'..='\u{10FFF}'
                    | '\u{1E800}'..='\u{1EFFF}'
            )
        })
}

fn is_white_space(text: &str, index: usize) -> bool {
    text.get(index..)
        .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

/// A glyph of the shaped line, in display order.
struct Placed {
    run_ix: usize,
    glyph_ix: usize,
    /// How far the next glyph in display order starts after this one.
    advance: Pixels,
}

fn rewrap(
    layout: &LineLayout,
    text: &str,
    wrap_width: Pixels,
    max_lines: Option<usize>,
) -> (LineLayout, SmallVec<[WrapBoundary; 1]>) {
    // The glyphs in display order, left to right.
    let mut placed: Vec<(Pixels, usize, usize)> = layout
        .runs
        .iter()
        .enumerate()
        .flat_map(|(run_ix, run)| {
            run.glyphs
                .iter()
                .enumerate()
                .map(move |(glyph_ix, glyph)| (glyph.position.x, run_ix, glyph_ix))
        })
        .collect();
    placed.sort_by(|a, b| a.0.0.total_cmp(&b.0.0));
    let placed: Vec<Placed> = placed
        .iter()
        .enumerate()
        .map(|(ix, &(x, run_ix, glyph_ix))| {
            let next_x = placed.get(ix + 1).map_or(layout.width, |next| next.0);
            Placed {
                run_ix,
                glyph_ix,
                advance: (next_x - x).max(px(0.)),
            }
        })
        .collect();
    let index_of = |glyph: &Placed| layout.runs[glyph.run_ix].glyphs[glyph.glyph_ix].index;

    // The clusters in reading order: the text index each starts at and the width of its glyphs.
    let mut clusters: Vec<(usize, Pixels)> = placed
        .iter()
        .map(|glyph| (index_of(glyph), glyph.advance))
        .collect();
    clusters.sort_by_key(|(index, _)| *index);
    clusters.dedup_by(|cluster, previous| {
        let same = cluster.0 == previous.0;
        if same {
            previous.1 += cluster.1;
        }
        same
    });

    // Where each row starts, as a position in `clusters`.
    let mut breaks = LineWrapper::break_indices(text).peekable();
    let mut row_starts = vec![0];
    let mut row_start = 0;
    let mut row_width = px(0.);
    let mut last_break = None;
    for (ix, &(index, width)) in clusters.iter().enumerate() {
        while breaks.next_if(|at| *at < index).is_some() {}
        if ix > row_start && breaks.peek() == Some(&index) {
            last_break = Some(ix);
        }
        row_width += width;
        // Trailing white space hangs past the end of its row.
        if is_white_space(text, index) {
            continue;
        }
        if row_width > wrap_width && ix > row_start {
            if max_lines.is_some_and(|max_lines| row_starts.len() >= max_lines) {
                break;
            }
            row_start = last_break.take().unwrap_or(ix);
            row_starts.push(row_start);
            row_width = clusters[row_start..=ix]
                .iter()
                .map(|(_, width)| *width)
                .sum();
        }
    }
    let row_text_starts: Vec<usize> = row_starts.iter().map(|ix| clusters[*ix].0).collect();

    // Each row's glyphs, in display order, rows laid end to end.
    let mut rows: Vec<Vec<&Placed>> = vec![Vec::new(); row_starts.len()];
    for glyph in &placed {
        let row = row_text_starts.partition_point(|start| *start <= index_of(glyph)) - 1;
        rows[row].push(glyph);
    }
    let mut runs: Vec<ShapedRun> = Vec::new();
    let mut boundaries = SmallVec::new();
    let mut x = px(0.);
    for (row_ix, row) in rows.iter().enumerate() {
        let mut previous_run = None;
        // A row's trailing white space hangs past its edge. Displayed before the row's text, as
        // in a right-to-left row, it must not push the text past the other edge.
        let is_visible = |glyph: &Placed| !is_white_space(text, index_of(glyph));
        let last_visible = row.iter().rposition(|glyph| is_visible(glyph));
        let last_visible_index = row
            .iter()
            .filter(|glyph| is_visible(glyph))
            .map(|glyph| index_of(glyph))
            .max();
        // In the last row it takes the room left, for the caret to go past a space as it is typed.
        let mut trailing: Vec<(usize, Pixels)> = row
            .iter()
            .map(|glyph| (index_of(glyph), glyph.advance))
            .filter(|(index, _)| Some(*index) > last_visible_index)
            .collect();
        trailing.sort_by_key(|(index, _)| *index);
        let mut room = if row_ix + 1 == rows.len() {
            let taken = row.iter().map(|glyph| glyph.advance).sum::<Pixels>()
                - trailing.iter().map(|(_, advance)| *advance).sum::<Pixels>();
            wrap_width - taken
        } else {
            px(0.)
        };
        let last_with_room = trailing
            .into_iter()
            .take_while(|(_, advance)| {
                room -= *advance;
                room >= px(0.)
            })
            .last()
            .map(|(index, _)| index);
        for (glyph_ix, glyph) in row.iter().enumerate() {
            if previous_run != Some(glyph.run_ix) {
                if previous_run.is_none() && row_ix > 0 {
                    boundaries.push(WrapBoundary {
                        run_ix: runs.len(),
                        glyph_ix: 0,
                    });
                }
                previous_run = Some(glyph.run_ix);
                runs.push(ShapedRun {
                    font_id: layout.runs[glyph.run_ix].font_id,
                    glyphs: Default::default(),
                });
            }
            let mut shaped = layout.runs[glyph.run_ix].glyphs[glyph.glyph_ix].clone();
            shaped.position.x = x;
            let hangs = last_visible.zip(last_visible_index).is_some_and(
                |(last_visible, last_visible_index)| {
                    glyph_ix < last_visible
                        && index_of(glyph) > last_visible_index
                        && Some(index_of(glyph)) > last_with_room
                },
            );
            if !hangs {
                x += glyph.advance;
            }
            runs.last_mut().unwrap().glyphs.push(shaped);
        }
    }

    let layout = LineLayout {
        font_size: layout.font_size,
        width: x,
        ascent: layout.ascent,
        descent: layout.descent,
        runs,
        len: layout.len,
    };
    (layout, boundaries)
}

#[cfg(test)]
mod tests {
    use super::{LineLayout, ShapedRun, WrapBoundary, px, wrap_in_reading_order};
    use crate::{FontId, GlyphId, ShapedGlyph, ShapedGlyphs, point};
    use smallvec::smallvec;
    use std::sync::Arc;

    /// A line shaped as a platform shapes `text` as a right-to-left paragraph whose every
    /// character is one glyph `advance` wide: the characters of `display` (the text in display
    /// order, left to right, each paired with its index in `text`).
    fn shaped(text: &str, display: &[usize], advance: f32) -> LineLayout {
        let glyphs: Vec<_> = display
            .iter()
            .enumerate()
            .map(|(column, &index)| ShapedGlyph {
                id: GlyphId(0),
                position: point(px(advance * column as f32), px(0.)),
                index,
                is_emoji: false,
            })
            .collect();
        LineLayout {
            font_size: px(16.),
            width: px(advance * glyphs.len() as f32),
            ascent: px(12.),
            descent: px(4.),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                glyphs: ShapedGlyphs::from_vec(glyphs),
            }],
            len: text.len(),
        }
    }

    /// Each row's glyphs, in display order.
    fn row_glyphs<'a>(
        layout: &'a LineLayout,
        boundaries: &[WrapBoundary],
    ) -> Vec<Vec<&'a ShapedGlyph>> {
        let mut rows = vec![Vec::new()];
        let mut boundaries = boundaries.iter().peekable();
        for (run_ix, run) in layout.runs.iter().enumerate() {
            for (glyph_ix, glyph) in run.glyphs.iter().enumerate() {
                if boundaries
                    .next_if_eq(&&WrapBoundary { run_ix, glyph_ix })
                    .is_some()
                {
                    rows.push(Vec::new());
                }
                rows.last_mut().unwrap().push(glyph);
            }
        }
        rows
    }

    /// Each row's characters, in display order.
    fn rows(text: &str, layout: &LineLayout, boundaries: &[WrapBoundary]) -> Vec<String> {
        row_glyphs(layout, boundaries)
            .iter()
            .map(|row| {
                row.iter()
                    .map(|glyph| text[glyph.index..].chars().next().unwrap())
                    .collect()
            })
            .collect()
    }

    /// "אבג def ghi." as a right-to-left paragraph displays, left to right: ".def ghi גבא", the
    /// space after the Hebrew between "ghi" and it.
    fn rtl_paragraph() -> (&'static str, LineLayout) {
        let text = "אבג def ghi.";
        let index = |c: char| text.find(c).unwrap();
        let display: Vec<usize> = [
            index('.'),
            index('d'),
            index('e'),
            index('f'),
            index('f') + 1,
            index('g'),
            index('h'),
            index('i'),
            index('ג') + 2,
            index('ג'),
            index('ב'),
            index('א'),
        ]
        .into();
        (text, shaped(text, &display, 10.))
    }

    /// The boundary `compute_wrap_boundaries` leaves in the middle of `rtl_paragraph`'s display
    /// order, where the platform shaped it.
    fn display_order_boundaries() -> smallvec::SmallVec<[WrapBoundary; 1]> {
        smallvec![WrapBoundary {
            run_ix: 0,
            glyph_ix: 4
        }]
    }

    #[test]
    fn a_right_to_left_paragraph_opens_on_its_first_row() {
        let (text, layout) = rtl_paragraph();
        let (layout, boundaries) = wrap_in_reading_order(
            Arc::new(layout),
            display_order_boundaries(),
            text,
            Some(px(45.)),
            None,
        );
        assert_eq!(rows(text, &layout, &boundaries), [" גבא", "def ", ".ghi"]);
    }

    #[test]
    fn rows_are_laid_end_to_end() {
        let (text, layout) = rtl_paragraph();
        let (layout, boundaries) = wrap_in_reading_order(
            Arc::new(layout),
            display_order_boundaries(),
            text,
            Some(px(45.)),
            None,
        );
        let xs: Vec<f32> = layout
            .runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .map(|g| g.position.x.0)
            .collect();
        // The space that ends the first row hangs past its left edge and takes no room.
        assert_eq!(
            xs,
            [0., 0., 10., 20., 30., 40., 50., 60., 70., 80., 90., 100.]
        );
        assert_eq!(layout.width, px(110.));
        assert_eq!(boundaries.len(), 2);
    }

    #[test]
    fn white_space_that_ends_a_right_to_left_row_takes_no_room_at_its_start() {
        let (text, layout) = rtl_paragraph();
        let wrap_width = px(45.);
        let (layout, boundaries) = wrap_in_reading_order(
            Arc::new(layout),
            display_order_boundaries(),
            text,
            Some(wrap_width),
            None,
        );
        let rows = row_glyphs(&layout, &boundaries);
        for (row_ix, row) in rows.iter().enumerate() {
            let start_x = row[0].position.x;
            let visible = |glyph: &&&ShapedGlyph| !text[glyph.index..].starts_with(' ');
            let first = row.iter().find(visible).unwrap();
            let last = row.iter().rfind(visible).unwrap();
            // Each glyph is 10 px wide.
            let end_x = last.position.x + px(10.);
            assert_eq!(
                first.position.x, start_x,
                "row {row_ix} starts with its text"
            );
            assert!(
                end_x - start_x <= wrap_width,
                "row {row_ix} is {:?} wide",
                end_x - start_x
            );
        }
        // "אבג " displays as " גבא": its space hangs at the left, "def " keeps its space at the
        // right end, where it is part of the left-to-right run.
        assert_eq!(rows[0][0].position.x, rows[0][1].position.x);
        assert_eq!(rows[1][3].position.x, px(60.));
    }

    #[test]
    fn white_space_that_ends_the_last_right_to_left_row_takes_the_room_left() {
        // "אבג דהו   ": three spaces after the second word, with room for two of them in its row.
        let text = "אבג דהו   ";
        let display = [15, 14, 13, 11, 9, 7, 6, 4, 2, 0];
        let (layout, boundaries) = wrap_in_reading_order(
            Arc::new(shaped(text, &display, 10.)),
            display_order_boundaries(),
            text,
            Some(px(55.)),
            None,
        );
        assert_eq!(rows(text, &layout, &boundaries), [" גבא", "   והד"]);
        let rows = row_glyphs(&layout, &boundaries);
        let xs = |row: usize| -> Vec<f32> {
            let start = rows[row][0].position.x;
            rows[row]
                .iter()
                .map(|glyph| (glyph.position.x - start).0)
                .collect()
        };
        assert_eq!(xs(0), [0., 0., 10., 20.]);
        assert_eq!(xs(1), [0., 0., 10., 20., 30., 40.]);
    }

    #[test]
    fn white_space_that_ends_a_row_inside_a_right_to_left_run_takes_no_room() {
        // "ab אבג דהו" is a left-to-right paragraph with a right-to-left run, which displays as
        // "ab והד גבא". The first row ends with the space between the Hebrew words, which is
        // displayed in the middle of the row, between "ab " and "גבא".
        let text = "ab אבג דהו";
        let display = [0, 1, 2, 14, 12, 10, 9, 7, 5, 3];
        let wrap_width = px(65.);
        let (layout, boundaries) = wrap_in_reading_order(
            Arc::new(shaped(text, &display, 10.)),
            display_order_boundaries(),
            text,
            Some(wrap_width),
            None,
        );
        assert_eq!(rows(text, &layout, &boundaries), ["ab  גבא", "והד"]);
        let rows = row_glyphs(&layout, &boundaries);
        let xs: Vec<f32> = rows[0].iter().map(|glyph| glyph.position.x.0).collect();
        assert_eq!(xs, [0., 10., 20., 30., 30., 40., 50.]);
        assert_eq!(rows[1][0].position.x, px(60.));
    }

    #[test]
    fn max_lines_keeps_the_rest_on_the_last_row() {
        let (text, layout) = rtl_paragraph();
        let (layout, boundaries) = wrap_in_reading_order(
            Arc::new(layout),
            display_order_boundaries(),
            text,
            Some(px(45.)),
            Some(2),
        );
        assert_eq!(rows(text, &layout, &boundaries), [" גבא", ".def ghi"]);
    }

    #[test]
    fn a_word_that_straddles_the_end_of_a_row_moves_to_the_next_row() {
        // "אבג d" would fit in 55 px, but "def" would be cut in two.
        let (text, layout) = rtl_paragraph();
        let (layout, boundaries) = wrap_in_reading_order(
            Arc::new(layout),
            display_order_boundaries(),
            text,
            Some(px(55.)),
            None,
        );
        assert_eq!(rows(text, &layout, &boundaries), [" גבא", "def ", ".ghi"]);
    }

    #[test]
    fn runs_listed_out_of_display_order_wrap_by_position() {
        // The Hebrew run is listed first, as it comes first in the text, but it is drawn right
        // of the Latin run.
        let (text, mut layout) = rtl_paragraph();
        let glyphs = std::mem::take(&mut layout.runs[0].glyphs).into_vec();
        let (latin, hebrew) = glyphs.split_at(8);
        layout.runs = vec![
            ShapedRun {
                font_id: FontId(1),
                glyphs: ShapedGlyphs::from_vec(hebrew.to_vec()),
            },
            ShapedRun {
                font_id: FontId(2),
                glyphs: ShapedGlyphs::from_vec(latin.to_vec()),
            },
        ];
        let (layout, boundaries) = wrap_in_reading_order(
            Arc::new(layout),
            display_order_boundaries(),
            text,
            Some(px(45.)),
            None,
        );
        assert_eq!(rows(text, &layout, &boundaries), [" גבא", "def ", ".ghi"]);
        // Each row starts a run of the font its glyphs were shaped with.
        let fonts: Vec<FontId> = boundaries
            .iter()
            .map(|boundary| layout.runs[boundary.run_ix].font_id)
            .collect();
        assert_eq!(layout.runs[0].font_id, FontId(1));
        assert_eq!(fonts, [FontId(2), FontId(2)]);
    }

    #[test]
    fn left_to_right_text_is_left_as_it_was_wrapped() {
        let text = "abc def ghi.";
        let layout = Arc::new(shaped(text, &(0..text.len()).collect::<Vec<_>>(), 10.));
        let boundaries = smallvec![
            WrapBoundary {
                run_ix: 0,
                glyph_ix: 4
            },
            WrapBoundary {
                run_ix: 0,
                glyph_ix: 8
            }
        ];
        let (rewrapped, rewrapped_boundaries) = wrap_in_reading_order(
            layout.clone(),
            boundaries.clone(),
            text,
            Some(px(45.)),
            None,
        );
        assert!(Arc::ptr_eq(&rewrapped, &layout));
        assert_eq!(rewrapped_boundaries, boundaries);
    }

    #[test]
    fn a_paragraph_that_fits_is_left_as_it_was_wrapped() {
        let (text, layout) = rtl_paragraph();
        let layout = Arc::new(layout);
        let (rewrapped, boundaries) =
            wrap_in_reading_order(layout.clone(), smallvec![], text, Some(px(200.)), None);
        assert!(Arc::ptr_eq(&rewrapped, &layout));
        assert!(boundaries.is_empty());
    }
}
