//! The tutorial's window, which opens beside jake's. It shows one lesson at
//! a time, and a click on a lesson's code puts it in jake's prompt. It opens
//! at the lesson left last, and marks the lessons finished and exercises
//! solved.

use std::collections::HashSet;
use std::path::PathBuf;

use gpui::assets::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui::component::scroll::Scrollbar;
use gpui::component::text::TextView as RichText;
use gpui::component::tooltip::Tooltip;
use gpui::component::{Disableable as _, Icon, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, EventEmitter,
    FocusHandle, FontWeight, InteractiveElement as _, IntoElement, ParentElement, Pixels, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled, StyledText, Subscription,
    Window, div, point, px, size,
};

use super::editor::highlight_lines;
use super::{Look, MonoText as _, Palette};
use crate::engine::Snapshot;
use crate::model::{Line, TextStyle};
use crate::tutorial::{self, Ending, Lesson, LessonState, Part, Progress};

/// How wide the window opens.
const WIDTH: f32 = 500.;

/// The narrowest jake's window is made to fit the tutorial beside it.
const NARROWEST: f32 = 640.;

/// What the tutorial asks of jake's window.
#[derive(Clone, Debug)]
pub enum TutorialEvent {
    /// Put this code in the prompt.
    Try(SharedString),
    /// Set up the practice folder and move there.
    SetUp,
}

/// The tutorial, open at one lesson.
pub struct TutorialView {
    lessons: Vec<Lesson>,
    /// The lesson shown, by its place in `lessons`.
    current: usize,
    /// Colors the code as the prompt does, once nushell has started.
    snapshot: Option<Snapshot>,
    /// Whether jake is in the practice folder.
    practicing: bool,
    /// The shown lesson's code and answers, highlighted, in order.
    code: Vec<Vec<Line>>,
    /// How far the person has come.
    progress: Progress,
    /// Where `progress` is kept, if anywhere.
    progress_file: Option<PathBuf>,
    /// The shown lesson's exercises whose answers are in sight, by their
    /// place among its parts.
    answers_shown: HashSet<usize>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    /// Closes this window along with jake's.
    _with_jake: Subscription,
}

impl EventEmitter<TutorialEvent> for TutorialView {}

impl TutorialView {
    fn new(
        snapshot: Option<Snapshot>,
        jake: gpui::WindowId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = window.window_handle();
        let lessons = tutorial::lessons();
        let progress_file = Progress::path();
        let progress = progress_file
            .as_deref()
            .map(Progress::read)
            .unwrap_or_default();
        let current = progress.start(&lessons);
        let mut view = Self {
            lessons,
            current,
            progress,
            progress_file,
            answers_shown: HashSet::new(),
            practicing: snapshot.as_ref().is_some_and(tutorial::is_practicing),
            snapshot,
            code: Vec::new(),
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            _with_jake: cx.on_window_closed(move |cx, closed| {
                if closed == jake {
                    // Later, since a window closed in here goes unheard, and
                    // jake quits when it hears the last one close.
                    cx.defer(move |cx| {
                        let _ = this.update(cx, |_, window, _| window.remove_window());
                    });
                }
            }),
        };
        view.show(current, cx);
        view
    }

    /// Turns to a lesson, from its top. The last lesson, with no Next to
    /// turn past it, is finished once reached.
    fn show(&mut self, lesson: usize, cx: &mut Context<Self>) {
        self.current = lesson;
        self.answers_shown.clear();
        self.progress.open(&self.lessons[lesson]);
        if lesson + 1 == self.lessons.len() {
            self.progress.finish(&self.lessons[lesson]);
        }
        self.keep_progress();
        self.highlight();
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    /// Writes the progress to its file.
    fn keep_progress(&mut self) {
        if let Some(path) = &self.progress_file
            && let Err(err) = self.progress.write(path)
        {
            log::warn!("{err:#}");
        }
    }

    /// The shown lesson's exercises not yet solved.
    ///
    /// # Returns
    ///
    /// The lesson's title, and each exercise's number in it, from 1, with
    /// its answer.
    pub fn open_exercises(&self) -> (SharedString, Vec<(usize, SharedString)>) {
        let lesson = &self.lessons[self.current];
        let open = lesson
            .answers()
            .enumerate()
            .map(|(index, answer)| (index + 1, answer.clone()))
            .filter(|(number, _)| !self.progress.is_solved(lesson, *number))
            .collect();
        (lesson.title.clone(), open)
    }

    /// Marks exercises of a lesson solved.
    ///
    /// # Arguments
    ///
    /// * `title` - The lesson's title.
    /// * `numbers` - The exercises' numbers in it, from 1.
    /// * `cx` - The view's context.
    pub fn solve(&mut self, title: &str, numbers: &[usize], cx: &mut Context<Self>) {
        let Some(lesson) = self.lessons.iter().find(|lesson| lesson.title == title) else {
            return;
        };
        for number in numbers {
            self.progress.solve(lesson, *number);
        }
        self.keep_progress();
        cx.notify();
    }

    /// Follows jake's Session as it changes.
    ///
    /// # Arguments
    ///
    /// * `snapshot` - The Session as it is now.
    /// * `cx` - The view's context.
    pub fn set_snapshot(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        self.practicing = tutorial::is_practicing(&snapshot);
        self.snapshot = Some(snapshot);
        self.highlight();
        cx.notify();
    }

    fn highlight(&mut self) {
        self.code = self.lessons[self.current]
            .parts
            .iter()
            .filter_map(|part| match part {
                Part::Try { source, .. } | Part::Exercise { answer: source } => {
                    Some(match &self.snapshot {
                        Some(snapshot) => {
                            let mut lines = highlight_lines(snapshot, source);
                            // Only mistakes get a background. Here that is a
                            // variable an earlier block will make.
                            for span in lines.iter_mut().flatten() {
                                if span.style.bg.is_some() {
                                    span.style = TextStyle::default();
                                }
                            }
                            lines
                        }
                        None => crate::ansi::parse(source),
                    })
                }
                Part::Prose(_) => None,
            })
            .collect();
    }

    /// The line over the lesson: which one it is, as a menu of them all, and
    /// the button that sets up the practice folder.
    fn render_header(&self, look: &Look, cx: &mut Context<Self>) -> impl IntoElement {
        let titles: Vec<(SharedString, LessonState)> = self
            .lessons
            .iter()
            .map(|lesson| (lesson.title.clone(), self.progress.state(lesson)))
            .collect();
        let palette = look.palette.clone();
        let current = self.current;
        let this = cx.weak_entity();
        div()
            .px_3()
            .py_2()
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(look.palette.border)
            .child(
                Button::new("lessons")
                    .ghost()
                    .small()
                    .label(format!("Lesson {} of {}", current + 1, titles.len()))
                    .dropdown_caret(true)
                    .tooltip("Go to another lesson")
                    .dropdown_menu(move |menu: PopupMenu, _, _| {
                        titles.iter().enumerate().fold(
                            menu.scrollable(true),
                            |menu, (index, (title, state))| {
                                let this = this.clone();
                                let label: SharedString = format!("{}. {title}", index + 1).into();
                                let here = index == current;
                                // The status icon takes the place of the
                                // check, so the lesson open shows in bold;
                                // `checked` still scrolls the menu to it.
                                menu.item(
                                    PopupMenuItem::element(move |_, _| {
                                        div()
                                            .when(here, |this| this.font_weight(FontWeight::BOLD))
                                            .child(label.clone())
                                    })
                                    .icon(status_icon(*state, &palette))
                                    .checked(here)
                                    .on_click(
                                        move |_, _, cx| {
                                            let _ = this.update(cx, |this, cx| {
                                                this.show(index, cx);
                                            });
                                        },
                                    ),
                                )
                            },
                        )
                    }),
            )
            .child(
                Button::new("set-up")
                    .map(|this| match self.practicing {
                        true => this.outline(),
                        false => this.primary(),
                    })
                    .small()
                    .label("Set Up Practice Folder")
                    .tooltip(
                        "Put the sample files back as they were, remove anything else in their \
                         folder, and move jake there",
                    )
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(TutorialEvent::SetUp))),
            )
    }

    /// Asks for the practice folder when jake isn't in it and the lesson
    /// uses its files.
    fn render_notice(&self, look: &Look) -> Option<impl IntoElement> {
        (!self.practicing && self.lessons[self.current].uses_files()).then(|| {
            div()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(look.palette.border)
                .bg(look.palette.accent_soft)
                .child(
                    "This lesson uses files in the practice folder, and jake isn't there. \
                     Set Up Practice Folder, above, writes the files and moves jake to them.",
                )
        })
    }

    /// The lesson's heading, prose, code and exercises.
    fn render_lesson(&self, look: &Look, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let lesson = &self.lessons[self.current];
        let mut code = self.code.iter();
        let mut exercises = 0;
        let title = div()
            .text_size(look.font_size * 1.5)
            .font_weight(FontWeight::BOLD)
            .child(lesson.title.clone())
            .into_any_element();
        let parts = lesson.parts.iter().enumerate().map(|(index, part)| {
            // Ids name the lesson too, so one lesson's text is never kept
            // for another's.
            let id = self.current * 1000 + index;
            match part {
                Part::Prose(text) => RichText::markdown(("prose", id), text.clone())
                    .selectable(true)
                    .on_link_click(|link, event, _, cx| {
                        if !event.is_right_click() {
                            cx.open_url(&tutorial::address(link));
                        }
                    })
                    .into_any_element(),
                Part::Try { source, ending } => {
                    let lines = code.next().map(Vec::as_slice).unwrap_or_default();
                    Self::render_code(id, source, *ending, lines, look, cx)
                }
                Part::Exercise { answer } => {
                    exercises += 1;
                    let exercise = Exercise {
                        id,
                        part: index,
                        answer,
                        lines: code.next().map(Vec::as_slice).unwrap_or_default(),
                        solved: self.progress.is_solved(lesson, exercises),
                        shown: self.answers_shown.contains(&index),
                    };
                    Self::render_exercise(exercise, look, cx)
                }
            }
        });
        std::iter::once(title).chain(parts).collect()
    }

    /// A card of code. A click puts the code in jake's prompt.
    fn render_code(
        id: usize,
        source: &SharedString,
        ending: Ending,
        lines: &[Line],
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = &look.palette;
        let (accent, source) = (palette.accent, source.clone());
        let tip = match ending {
            Ending::Enter | Ending::Waits => "Put this in jake's prompt, where Enter runs it",
            Ending::Unfinished => "Put this in jake's prompt, to carry on from there",
            Ending::Fails => "Put this bash in jake's prompt, where Enter shows what Nushell says",
        };
        div()
            .id(("code", id))
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(palette.border)
            .bg(palette.surface)
            .mono_text(look)
            .cursor_pointer()
            .hover(move |this| this.border_color(accent))
            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(TutorialEvent::Try(source.clone()))))
            .children(lines.iter().map(|line| {
                let (text, highlights) = super::text::styled_line(line, look);
                div().child(StyledText::new(text).with_highlights(highlights))
            }))
            .into_any_element()
    }

    /// An exercise: whether it is solved, and its answer, out of sight
    /// until asked for.
    fn render_exercise(exercise: Exercise, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let palette = &look.palette;
        let Exercise {
            id,
            part,
            answer,
            lines,
            solved,
            shown,
        } = exercise;
        let (heading, note) = match solved {
            true => ("Solved", "Your result matched the answer's."),
            false => (
                "Your turn",
                "Run your pipeline in jake, and it checks the result against the answer's.",
            ),
        };
        let toggle = Button::new(("answer", id))
            .ghost()
            .xsmall()
            .label(match shown {
                true => "Hide Answer",
                false => "Show Answer",
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.answers_shown.remove(&part) {
                    this.answers_shown.insert(part);
                }
                cx.notify();
            }));
        div()
            .id(("exercise", id))
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(match solved {
                true => palette.success,
                false => palette.border,
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(match solved {
                                true => palette.success,
                                false => palette.ink,
                            })
                            .child(heading),
                    )
                    .child(toggle),
            )
            .child(div().text_color(palette.muted).child(note))
            .when(shown, |this| {
                this.child(Self::render_code(
                    id,
                    answer,
                    Ending::Enter,
                    lines,
                    look,
                    cx,
                ))
            })
            .into_any_element()
    }

    /// The buttons that turn to the lessons before and after.
    fn render_footer(&self, look: &Look, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.current;
        let next = self.lessons.get(current + 1);
        div()
            .px_3()
            .py_2()
            .flex()
            .justify_between()
            .border_t_1()
            .border_color(look.palette.border)
            .child(
                Button::new("back")
                    .ghost()
                    .small()
                    .label("Back")
                    .disabled(current == 0)
                    .on_click(cx.listener(move |this, _, _, cx| this.show(current - 1, cx))),
            )
            .children(next.map(|next| {
                Button::new("next")
                    .primary()
                    .small()
                    .label(format!("Next: {}", next.title))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.progress.finish(&this.lessons[current]);
                        this.show(current + 1, cx);
                    }))
            }))
    }
}

/// The icon the lesson menu marks a lesson with: a check once it is
/// finished, a dot while it is in progress, and an empty circle before it
/// is opened.
fn status_icon(state: LessonState, palette: &Palette) -> Icon {
    let (name, color) = match state {
        LessonState::Finished => (IconName::CircleCheck, palette.success),
        LessonState::InProgress => (IconName::CircleDot, palette.accent),
        LessonState::NotStarted => (IconName::Circle, palette.muted),
    };
    Icon::new(name).text_color(color)
}

/// What an exercise's card shows.
struct Exercise<'a> {
    /// Its element id, unique among the lesson's parts.
    id: usize,
    /// Its place among the lesson's parts.
    part: usize,
    answer: &'a SharedString,
    /// The answer, highlighted.
    lines: &'a [Line],
    solved: bool,
    /// Whether the answer is in sight.
    shown: bool,
}

impl Render for TutorialView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        div()
            .track_focus(&self.focus)
            .on_action(|_: &super::actions::CloseWindow, window, _| window.remove_window())
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.canvas)
            .font_family(look.ui_font.clone())
            .text_size(look.font_size)
            .text_color(palette.ink)
            .child(
                gpui::component::TitleBar::new()
                    .h(px(super::TITLE_BAR_HEIGHT))
                    .child(div().font_weight(FontWeight::BOLD).child("Tutorial")),
            )
            .child(self.render_header(&look, cx))
            .children(self.render_notice(&look))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("lesson")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px_4()
                            .py_3()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .children(self.render_lesson(&look, cx)),
                    )
                    .child(Scrollbar::vertical(&self.scroll)),
            )
            .child(self.render_footer(&look, cx))
    }
}

/// Where the tutorial opens: beside jake's window, right of it or else left.
/// When neither side has the room, it takes the right edge of the screen,
/// and jake's window gives way if that leaves it wide enough to use.
///
/// # Returns
///
/// The tutorial's bounds, and the width jake's window should change to.
fn beside(jake: Bounds<Pixels>, screen: Bounds<Pixels>) -> (Bounds<Pixels>, Option<Pixels>) {
    let width = px(WIDTH);
    let at = |x| Bounds::new(point(x, jake.top()), size(width, jake.size.height));
    if screen.right() - jake.right() >= width {
        return (at(jake.right()), None);
    }
    if jake.left() - screen.left() >= width {
        return (at(jake.left() - width), None);
    }
    let edge = screen.right() - width;
    let left_over = edge - jake.left();
    (at(edge), (left_over >= px(NARROWEST)).then_some(left_over))
}

/// Opens the tutorial in a window of its own, beside jake's.
///
/// # Arguments
///
/// * `snapshot` - The Session, to highlight code as its prompt does.
/// * `window` - jake's window, which is narrowed when the screen has no room
///   beside it.
/// * `cx` - The app.
///
/// # Returns
///
/// The window, and the tutorial, to listen for [`TutorialEvent`]s.
///
/// # Errors
///
/// Returns an error when the window can't be opened.
pub fn open(
    snapshot: Option<Snapshot>,
    window: &mut Window,
    cx: &mut App,
) -> anyhow::Result<(AnyWindowHandle, Entity<TutorialView>)> {
    let bounds = window.display(cx).map(|display| {
        let (bounds, narrowed) = beside(window.bounds(), display.visible_bounds());
        // Windows can't resize a maximized window, nor macOS a full screen.
        let fixed = window.is_fullscreen() || (cfg!(windows) && window.is_maximized());
        if let Some(width) = narrowed.filter(|_| !fixed) {
            window.resize(size(width, window.viewport_size().height));
        }
        bounds
    });
    let mut options = super::window_options(bounds, true, cx);
    options.window_min_size = Some(size(px(360.), px(360.)));
    if let Some(titlebar) = &mut options.titlebar {
        titlebar.title = Some("jake tutorial".into());
    }
    let jake = window.window_handle().window_id();
    gpui::open_window(options, cx, |window, cx| {
        cx.new(|cx| TutorialView::new(snapshot, jake, window, cx))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(x: f32, width: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(50.)), size(px(width), px(780.)))
    }

    #[test]
    fn the_tutorial_opens_on_the_side_with_room() {
        let screen = bounds(0., 2560.);

        assert_eq!(
            beside(bounds(100., 1180.), screen),
            (bounds(1280., WIDTH), None)
        );
        assert_eq!(
            beside(bounds(1300., 1180.), screen),
            (bounds(800., WIDTH), None)
        );
    }

    #[test]
    fn jake_gives_way_on_a_small_screen_but_stays_usable() {
        let screen = bounds(0., 1512.);

        assert_eq!(
            beside(bounds(166., 1180.), screen),
            (bounds(1012., WIDTH), Some(px(846.)))
        );
        assert_eq!(
            beside(bounds(450., 1000.), screen),
            (bounds(1012., WIDTH), None)
        );
    }
}
