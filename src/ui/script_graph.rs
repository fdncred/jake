//! Where the script debugger draws a script's graph: each pipeline as cards
//! joined from left to right, statements from the top down, each body in a
//! frame, a closure's frame below the card that holds it, and wires from a
//! variable to the cards that read it and from a call to the `def` it runs.
//!
//! Sizes are logical pixels from the graph's top left. Text is measured by
//! its characters, since cards draw it in a monospace font.

use std::collections::HashMap;

use crate::script::{Binding, Element, Frame, Item, Point, Script};

const MARGIN: f32 = 28.;
/// A card's height: its name, the rest of its text, and what it passed on.
pub const CARD_HEIGHT: f32 = 62.;
const CARD_MIN: f32 = 136.;
const CARD_MAX: f32 = 300.;
/// A card's padding either side of its text, and the stripe of its kind.
const CARD_PADDING: f32 = 32.;
/// The line into a pipeline's first card, and out of its last.
const STUB: f32 = 28.;
/// The line between two cards, with a junction in its middle.
const GAP: f32 = 40.;
/// The radius of a junction's dot at rest.
pub const DOT_RADIUS: f32 = 6.;
const ROW_GAP: f32 = 30.;
const FRAME_PADDING: f32 = 16.;
/// The band at a frame's top, which its title sits in.
pub const FRAME_TITLE: f32 = 28.;
const FRAME_MIN: f32 = 140.;
/// The space between a card and the frames of the closures it holds.
const INNER_GAP: f32 = 28.;
/// The space between two frames side by side.
const FRAME_GAP: f32 = 20.;
const PILL_HEIGHT: f32 = 26.;
const PILL_GAP: f32 = 18.;
const NOTE_HEIGHT: f32 = 26.;
/// The text size the sizes here are for; a graph is scaled from it.
pub const STANDARD_FONT_SIZE: f32 = 14.;
/// How wide a character is, for the font size, in a monospace font.
const CHAR_WIDTH: f32 = 0.6;
/// The size of a card's name and of the rest of its text, for the font
/// size; small text, such as a frame's title, is at the second.
pub const NAME_SCALE: f32 = 0.86;
/// See [`NAME_SCALE`].
pub const DETAIL_SCALE: f32 = 0.72;

/// A rectangle on the graph.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    /// Its left edge.
    pub x: f32,
    /// Its top edge.
    pub y: f32,
    /// Its width.
    pub w: f32,
    /// Its height.
    pub h: f32,
}

impl Rect {
    /// The smallest rectangle holding all of `points`. A curve's start, end
    /// and control points hold the whole curve, so it bounds a wire.
    pub fn around(points: &[(f32, f32)]) -> Rect {
        let (mut left, mut top) = (f32::INFINITY, f32::INFINITY);
        let (mut right, mut bottom) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for &(x, y) in points {
            (left, top) = (left.min(x), top.min(y));
            (right, bottom) = (right.max(x), bottom.max(y));
        }
        Rect {
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
        }
    }

    /// Whether any of `other` is inside it, not just touching its edge.
    pub fn overlaps(&self, other: &Rect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    fn right(&self) -> f32 {
        self.x + self.w
    }

    fn bottom(&self) -> f32 {
        self.y + self.h
    }

    fn center(&self) -> f32 {
        self.x + self.w / 2.
    }

    #[cfg(test)]
    fn contains(&self, other: &Rect) -> bool {
        other.x >= self.x
            && other.y >= self.y
            && other.right() <= self.right()
            && other.bottom() <= self.bottom()
    }
}

/// A pipeline element's card.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    /// Where it is.
    pub rect: Rect,
    /// Which of the script's pipelines it is in.
    pub pipeline: usize,
    /// Which element of the pipeline it is.
    pub element: usize,
}

/// A junction's dot, on the line between two cards.
#[derive(Clone, Debug, PartialEq)]
pub struct Dot {
    /// Its center.
    pub at: (f32, f32),
    /// Which junction it is.
    pub point: Point,
}

/// A variable's pill, after the pipeline that gives it its value.
#[derive(Clone, Debug, PartialEq)]
pub struct Pill {
    /// Where it is.
    pub rect: Rect,
    /// The variable.
    pub binding: Binding,
    /// The junction whose data is the variable's value, when one pipeline
    /// gives it.
    pub value: Option<Point>,
}

/// A frame round a body of the script.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameBox {
    /// Where it is.
    pub rect: Rect,
    /// What heads it.
    pub title: String,
}

/// A declaration with nothing to step through, such as `use std/log`.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    /// Where it is.
    pub rect: Rect,
    /// What it says.
    pub text: String,
}

/// What a wire joins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wire {
    /// One element's output into the next's input.
    Pipe,
    /// A variable to an element that reads it.
    Variable,
    /// An element to the `def` it calls.
    Call,
    /// An element to the frame of a closure it holds.
    Body,
}

/// A wire, as a cubic curve: its start, two control points, and its end.
#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    /// What it joins.
    pub wire: Wire,
    /// The curve's points.
    pub points: [(f32, f32); 4],
    /// The card that reads the variable, makes the call or holds the
    /// closure, as its pipeline and element; `None` for a pipe.
    pub card: Option<(usize, usize)>,
}

/// A script's graph, laid out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    /// The frames, each before those inside it.
    pub frames: Vec<FrameBox>,
    /// The cards.
    pub cards: Vec<Card>,
    /// The junctions' dots.
    pub dots: Vec<Dot>,
    /// The variables' pills.
    pub pills: Vec<Pill>,
    /// The declarations.
    pub notes: Vec<Note>,
    /// The wires.
    pub edges: Vec<Edge>,
    /// How wide all of it is.
    pub width: f32,
    /// How tall all of it is.
    pub height: f32,
}

impl Graph {
    #[cfg(test)]
    /// The card of `element` of `pipeline`.
    pub fn card(&self, pipeline: usize, element: usize) -> Option<&Card> {
        self.cards
            .iter()
            .find(|card| card.pipeline == pipeline && card.element == element)
    }

    /// The graph with everything `scale` times as big.
    fn scaled(mut self, scale: f32) -> Self {
        let Self {
            frames,
            cards,
            dots,
            pills,
            notes,
            edges,
            width,
            height,
        } = &mut self;
        let rects = (frames.iter_mut().map(|frame| &mut frame.rect))
            .chain(cards.iter_mut().map(|card| &mut card.rect))
            .chain(pills.iter_mut().map(|pill| &mut pill.rect))
            .chain(notes.iter_mut().map(|note| &mut note.rect))
            .flat_map(|Rect { x, y, w, h }| [x, y, w, h]);
        let points = (dots.iter_mut().map(|dot| &mut dot.at))
            .chain(edges.iter_mut().flat_map(|edge| &mut edge.points))
            .flat_map(|(x, y)| [x, y]);
        for length in rects.chain(points).chain([width, height]) {
            *length *= scale;
        }
        self
    }

    /// The dot of junction `point`.
    pub fn dot(&self, point: Point) -> Option<&Dot> {
        self.dots.iter().find(|dot| dot.point == point)
    }
}

/// Lays out `script`'s graph.
///
/// # Arguments
///
/// * `script` - The script.
/// * `font_size` - The size of the text, which everything is sized to hold.
///
/// # Returns
///
/// The graph, its frames, cards, dots, pills and wires in place.
pub fn layout(script: &Script, font_size: f32) -> Graph {
    let mut layout = Layout {
        script,
        name_char: STANDARD_FONT_SIZE * NAME_SCALE * CHAR_WIDTH,
        detail_char: STANDARD_FONT_SIZE * DETAIL_SCALE * CHAR_WIDTH,
        graph: Graph::default(),
        pills: HashMap::new(),
        defines: HashMap::new(),
    };
    let (width, height) = layout.items(&script.items, MARGIN, MARGIN);
    layout.wire_reads_and_calls();
    Graph {
        width: width + MARGIN * 2.,
        height: height + MARGIN * 2.,
        ..layout.graph
    }
    .scaled(font_size / STANDARD_FONT_SIZE)
}

/// The state of a layout under way.
struct Layout<'a> {
    script: &'a Script,
    /// How wide a character of a card's name is.
    name_char: f32,
    /// How wide a character of small text is.
    detail_char: f32,
    graph: Graph,
    /// Each variable's pill, by the variable's id.
    pills: HashMap<usize, Rect>,
    /// Each `def`'s frame, by the id of the command it defines.
    defines: HashMap<usize, Rect>,
}

impl Layout<'_> {
    /// Lays out `items` from the top down, from `(x, y)`.
    ///
    /// # Returns
    ///
    /// How wide and tall they are.
    fn items(&mut self, items: &[Item], x: f32, y: f32) -> (f32, f32) {
        let (mut right, mut bottom) = (x, y);
        for (index, item) in items.iter().enumerate() {
            let top = if index == 0 { y } else { bottom + ROW_GAP };
            let (width, height) = match item {
                Item::Flow {
                    pipeline,
                    binds,
                    inner,
                } => self.flow(*pipeline, binds.as_ref(), inner, (x, top)),
                Item::Frame(frame) => self.frame(frame, x, top),
                Item::Variable(binding) => self.pill(binding, None, x, top),
                Item::Note(text) => {
                    let rect = Rect {
                        x,
                        y: top,
                        w: self.small_width(text),
                        h: NOTE_HEIGHT,
                    };
                    self.graph.notes.push(Note {
                        rect,
                        text: text.clone(),
                    });
                    (rect.w, rect.h)
                }
            };
            right = right.max(x + width);
            bottom = top + height;
        }
        (right - x, bottom - y)
    }

    /// Lays out one pipeline's cards from left to right, its variable's
    /// pill after them, and its closures' frames below the cards holding
    /// them, from `(x, top)`.
    fn flow(
        &mut self,
        pipeline: usize,
        binds: Option<&Binding>,
        inner: &[(usize, Frame)],
        (x, top): (f32, f32),
    ) -> (f32, f32) {
        let elements = &self.script.pipelines[pipeline].elements;
        let middle = top + CARD_HEIGHT / 2.;
        let mut cards: Vec<Rect> = Vec::with_capacity(elements.len());
        let mut left = x + STUB;
        for element in elements {
            let rect = Rect {
                x: left,
                y: top,
                w: self.card_width(element),
                h: CARD_HEIGHT,
            };
            left = rect.right() + GAP;
            cards.push(rect);
        }
        let (Some(first), Some(last)) = (cards.first().copied(), cards.last().copied()) else {
            return (0., 0.);
        };
        let ends: Vec<f32> = std::iter::once(x + DOT_RADIUS)
            .chain(
                cards
                    .windows(2)
                    .map(|pair| (pair[0].right() + pair[1].x) / 2.),
            )
            .chain(std::iter::once(last.right() + STUB - DOT_RADIUS))
            .collect();
        for (position, at) in ends.iter().enumerate() {
            self.graph.dots.push(Dot {
                at: (*at, middle),
                point: Point { pipeline, position },
            });
        }
        let lines = std::iter::once((ends[0], first.x))
            .chain(cards.windows(2).map(|pair| (pair[0].right(), pair[1].x)))
            .chain(std::iter::once((last.right(), ends[ends.len() - 1])));
        for (from, to) in lines {
            self.straight(Wire::Pipe, (from, middle), (to, middle));
        }
        for (element, rect) in cards.iter().enumerate() {
            self.graph.cards.push(Card {
                rect: *rect,
                pipeline,
                element,
            });
        }
        let mut right = ends[ends.len() - 1] + DOT_RADIUS;
        if let Some(binding) = binds {
            let value = Point {
                pipeline,
                position: elements.len(),
            };
            let pill_x = right + PILL_GAP;
            self.straight(Wire::Pipe, (right, middle), (pill_x, middle));
            let (width, _) = self.pill(binding, Some(value), pill_x, middle - PILL_HEIGHT / 2.);
            right = pill_x + width;
        }
        let below = top + CARD_HEIGHT + INNER_GAP;
        let (mut next_x, mut lowest) = (x, 0_f32);
        for (element, frame) in inner {
            let owner = cards[*element];
            let frame_x = owner.x.max(next_x);
            let (width, height) = self.frame(frame, frame_x, below);
            let into = owner.center().clamp(frame_x + 16., frame_x + width - 16.);
            let from = (owner.center(), owner.bottom());
            self.curve(Wire::Body, Some((pipeline, *element)), from, (into, below));
            next_x = frame_x + width + FRAME_GAP;
            lowest = lowest.max(height);
            right = right.max(frame_x + width);
        }
        let height = match inner.is_empty() {
            true => CARD_HEIGHT,
            false => CARD_HEIGHT + INNER_GAP + lowest,
        };
        (right - x, height)
    }

    /// Lays out a frame round what `frame` holds, from `(x, top)`.
    fn frame(&mut self, frame: &Frame, x: f32, top: f32) -> (f32, f32) {
        let index = self.graph.frames.len();
        self.graph.frames.push(FrameBox {
            rect: Rect::default(),
            title: frame.title.clone(),
        });
        let (width, height) = self.items(&frame.items, x + FRAME_PADDING, top + FRAME_TITLE);
        let rect = Rect {
            x,
            y: top,
            w: (width + FRAME_PADDING * 2.)
                .max(self.small_width(&frame.title))
                .max(FRAME_MIN),
            h: FRAME_TITLE + height + FRAME_PADDING / 2.,
        };
        self.graph.frames[index].rect = rect;
        if let Some(command) = frame.defines {
            self.defines.insert(command, rect);
        }
        (rect.w, rect.h)
    }

    /// Lays out a variable's pill at `(x, top)`.
    fn pill(&mut self, binding: &Binding, value: Option<Point>, x: f32, top: f32) -> (f32, f32) {
        let rect = Rect {
            x,
            y: top,
            w: self.small_width(&format!("${}", binding.name)),
            h: PILL_HEIGHT,
        };
        self.pills.insert(binding.var, rect);
        self.graph.pills.push(Pill {
            rect,
            binding: binding.clone(),
            value,
        });
        (rect.w, rect.h)
    }

    /// Wires each variable to the cards that read it, and each call to the
    /// frame of the `def` it runs, once everything is in place.
    fn wire_reads_and_calls(&mut self) {
        let mut wires = Vec::new();
        for card in &self.graph.cards {
            let element = &self.script.pipelines[card.pipeline].elements[card.element];
            let (rect, at) = (card.rect, Some((card.pipeline, card.element)));
            for pill in element.reads.iter().filter_map(|var| self.pills.get(var)) {
                wires.push((Wire::Variable, at, ends(pill, &rect)));
            }
            if let Some(frame) = element.calls.and_then(|command| self.defines.get(&command)) {
                wires.push((Wire::Call, at, ends(&rect, frame)));
            }
        }
        for (wire, card, (from, to)) in wires {
            self.curve(wire, card, from, to);
        }
    }

    fn card_width(&self, element: &Element) -> f32 {
        let name = chars(&element.name) * self.name_char;
        let detail = chars(&element.detail) * self.detail_char;
        (name.max(detail) + CARD_PADDING).clamp(CARD_MIN, CARD_MAX)
    }

    /// The width of a pill, note or frame title holding `text`.
    fn small_width(&self, text: &str) -> f32 {
        chars(text) * self.detail_char + FRAME_PADDING * 2.
    }

    fn straight(&mut self, wire: Wire, from: (f32, f32), to: (f32, f32)) {
        self.graph.edges.push(Edge {
            wire,
            points: [from, from, to, to],
            card: None,
        });
    }

    /// A curve that leaves `from` and reaches `to` upright, for `card`.
    fn curve(
        &mut self,
        wire: Wire,
        card: Option<(usize, usize)>,
        from: (f32, f32),
        to: (f32, f32),
    ) {
        let bend = (to.1 - from.1) / 2.;
        self.graph.edges.push(Edge {
            wire,
            points: [from, (from.0, from.1 + bend), (to.0, to.1 - bend), to],
            card,
        });
    }
}

/// The ends of a wire between two rectangles: out of the bottom of `from`
/// into the top of `to` when `to` is below, and out of the top into the
/// bottom when it is above.
fn ends(from: &Rect, to: &Rect) -> ((f32, f32), (f32, f32)) {
    if to.y >= from.bottom() {
        ((from.center(), from.bottom()), (to.center(), to.y))
    } else {
        ((from.center(), from.y), (to.center(), to.bottom()))
    }
}

fn chars(text: &str) -> f32 {
    text.chars().count() as f32
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::script::outline;

    fn graph(source: &str) -> (Script, Graph) {
        let snapshot = crate::engine::test_snapshot();
        let script =
            outline(&snapshot.engine_state, Path::new("/tmp/graph.nu"), source).expect("parses");
        let graph = layout(&script, 14.);
        (script, graph)
    }

    /// Cards that overlap one another or a frame they aren't in, and cards
    /// outside the graph.
    fn misplaced(graph: &Graph) -> Vec<String> {
        let mut found = Vec::new();
        let whole = Rect {
            x: 0.,
            y: 0.,
            w: graph.width,
            h: graph.height,
        };
        for (index, card) in graph.cards.iter().enumerate() {
            if !whole.contains(&card.rect) {
                found.push(format!("{card:?} is outside the graph"));
            }
            for other in &graph.cards[index + 1..] {
                if card.rect.overlaps(&other.rect) {
                    found.push(format!("{card:?} overlaps {other:?}"));
                }
            }
        }
        found
    }

    #[test]
    fn a_rect_around_a_curve_holds_its_points() {
        let rect = |x, y, w, h| Rect { x, y, w, h };

        let around = Rect::around(&[(10., 40.), (10., 25.), (60., 25.), (60., 5.)]);

        assert_eq!(around, rect(10., 5., 50., 35.));
        assert!(around.overlaps(&rect(50., 30., 100., 100.)));
        assert!(
            !around.overlaps(&rect(60., 0., 10., 10.)),
            "touching isn't overlapping"
        );
    }

    #[test]
    fn a_pipelines_cards_run_left_to_right_between_its_junctions() {
        let (_, graph) = graph("ls | where size > 1kb | length");

        let lefts: Vec<f32> = graph.cards.iter().map(|card| card.rect.x).collect();
        let dots: Vec<f32> = graph.dots.iter().map(|dot| dot.at.0).collect();

        assert_eq!(lefts.len(), 3);
        assert!(lefts.windows(2).all(|pair| pair[0] < pair[1]), "{lefts:?}");
        assert_eq!(dots.len(), 4);
        for (card, between) in graph.cards.iter().zip(dots.windows(2)) {
            assert!(between[0] < card.rect.x && card.rect.right() < between[1]);
        }
        assert!(misplaced(&graph).is_empty(), "{:?}", misplaced(&graph));
    }

    #[test]
    fn a_closure_sits_in_a_frame_below_the_card_holding_it() {
        let (script, graph) = graph("[1 2] | each { |x| $x * 2 } | math sum");

        let each = graph.card(0, 1).expect("each's card");
        let frame = &graph.frames[0];
        let body = graph.card(1, 0).expect("the closure's card");

        assert_eq!(frame.title, "each |x|");
        assert!(frame.rect.y >= each.rect.bottom());
        assert!(frame.rect.x <= each.rect.center());
        assert!(frame.rect.contains(&body.rect));
        assert_eq!(script.pipelines.len(), 2);
        let wired = graph.edges.iter().any(|edge| edge.wire == Wire::Body);
        assert!(wired, "each is wired to its closure");
        assert!(misplaced(&graph).is_empty(), "{:?}", misplaced(&graph));
    }

    #[test]
    fn a_variable_is_wired_to_what_reads_it_and_a_call_to_its_def() {
        let source = "def twice [n: int] { $n * 2 }\n\
            let files = ls | length\n\
            if $files > 0 { twice $files }";
        let (_, graph) = graph(source);

        let pill = graph.pills.first().expect("a pill for $files");
        let reader = graph
            .cards
            .iter()
            .find(|card| card.pipeline == 2)
            .expect("the card calling twice");
        let wires = |wire: Wire| -> Vec<&Edge> {
            graph
                .edges
                .iter()
                .filter(|edge| edge.wire == wire)
                .collect()
        };

        assert_eq!(pill.binding.name, "files");
        assert_eq!(
            pill.value,
            Some(Point {
                pipeline: 1,
                position: 2
            })
        );
        let variable = wires(Wire::Variable);
        assert_eq!(variable.len(), 1, "{variable:?}");
        assert_eq!(variable[0].points[3], (reader.rect.center(), reader.rect.y));
        let call = wires(Wire::Call);
        assert_eq!(call.len(), 1, "{call:?}");
        assert_eq!(call[0].points[3].1, graph.frames[0].rect.bottom());
        assert!(misplaced(&graph).is_empty(), "{:?}", misplaced(&graph));
    }

    #[test]
    fn frames_hold_what_is_inside_them_one_below_another() {
        let source = "def main [] {\n\
            \x20   if true { [1] | length } else { 0 }\n\
            \x20   for x in [1 2] { $x | into string }\n\
            }";
        let (_, graph) = graph(source);

        let titles: Vec<&str> = graph
            .frames
            .iter()
            .map(|frame| frame.title.as_str())
            .collect();
        let main = graph.frames[0].rect;

        assert_eq!(titles, ["def main []", "if true", "else", "for x in [1 2]"]);
        for inner in &graph.frames[1..] {
            assert!(main.contains(&inner.rect), "{inner:?}");
        }
        let tops: Vec<f32> = graph.frames[1..].iter().map(|frame| frame.rect.y).collect();
        assert!(tops.windows(2).all(|pair| pair[0] < pair[1]), "{tops:?}");
        for card in &graph.cards {
            assert!(main.contains(&card.rect), "{card:?}");
        }
    }
}
