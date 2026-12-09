//! Agents in the Transcript: source a coding agent sends through `jake mcp`
//! runs in the first window's Session as Entries marked Agent. Source that
//! only reads runs at once; the rest waits on a card above the Prompt
//! Editor until the person runs, edits or declines it.

use std::collections::{HashMap, VecDeque};

use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::notification::Notification;
use gpui::component::{Icon, Selectable as _, Sizable as _, WindowExt as _};
use gpui::{
    AnyElement, AppContext as _, BorrowAppContext as _, Context, Entity, InteractiveElement as _,
    IntoElement, ParentElement, StatefulInteractiveElement as _, Styled, Window, div, px,
};

use super::notebook::Kept;
use super::{EntryState, Workspace};
use crate::agent::{AgentEvent, Call, DECLINED, Server};
use crate::engine::Status;
use crate::model::{EntryId, Line};
use crate::stages;
use crate::ui::effects::EffectsView;
use crate::ui::{Look, MonoText as _};

/// What an agent is told when its call never finished.
const ABANDONED: &str = "jake's Session restarted before this finished.";

/// What an agent is told of a call that showed nothing.
const NO_OUTPUT: &str = "(no output)";

/// The most of the window's height a card's Effects panel takes before it
/// scrolls.
const EFFECTS_SHARE: f32 = 0.35;

/// The agent server, kept by the app so any window's Agents setting turns
/// it on or off. Calls go to the first window.
pub(super) struct AgentHost {
    events: async_channel::Sender<AgentEvent>,
    server: Option<Server>,
}

impl gpui::Global for AgentHost {}

/// The agents' calls a window holds.
#[derive(Default)]
pub(super) struct Agents {
    /// Calls not yet run, oldest first. The first becomes the card, unless
    /// it may run at once, when nothing else runs.
    waiting: VecDeque<Waiting>,
    /// Calls running as Entries.
    running: HashMap<EntryId, Running>,
}

struct Waiting {
    call: Call,
    /// Set once the call is found to need the person.
    card: Option<Card>,
}

/// A call waiting for the person, as the card shows it.
struct Card {
    lines: Vec<Line>,
    /// What in it needs the person, such as "`save` can change things".
    reason: String,
    /// Whether an Effect Probe can show what it changes.
    has_effects: bool,
    effects: Option<Entity<EffectsView>>,
    /// Set while the person edits it in the Prompt Editor.
    editing: bool,
}

struct Running {
    call: Call,
    /// What the person ran in its place, when they edited it.
    edited: Option<String>,
}

impl Workspace {
    /// Makes this window the one agents' calls go to, and serves them when
    /// the settings say to.
    pub(super) fn host_agents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (events, received) = async_channel::unbounded();
        self._agent_events = cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = received.recv().await {
                if this
                    .update_in(cx, |this, window, cx| {
                        this.on_agent_event(event, window, cx)
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        cx.set_global(AgentHost {
            events,
            server: None,
        });
        // The app's own hook, not this window's: the server outlives the
        // window once a branch's window is all that's left. Dropping it
        // removes the address, so `jake mcp` says jake isn't running.
        let app: &mut gpui::App = cx;
        app.on_app_quit(|cx| {
            if cx.has_global::<AgentHost>() {
                cx.update_global::<AgentHost, _>(|host, _| host.server = None);
            }
            async {}
        })
        .detach();
        self.apply_agents(window, cx);
    }

    /// Starts or stops serving agents as this window's settings say.
    pub(super) fn apply_agents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !cx.has_global::<AgentHost>() {
            return;
        }
        let on = self.settings.agents;
        let started = cx.update_global::<AgentHost, _>(|host, _| {
            match (on, host.server.is_some()) {
                (true, false) => {
                    host.server = Some(Server::start(host.events.clone())?);
                }
                (false, true) => host.server = None,
                (true, true) | (false, false) => {}
            }
            Ok::<_, crate::agent::AgentError>(())
        });
        if let Err(err) = started {
            log::error!("could not serve agents: {err}");
            window.push_notification(Notification::error(format!("Agents: {err}")), cx);
        }
    }

    fn on_agent_event(&mut self, event: AgentEvent, window: &mut Window, cx: &mut Context<Self>) {
        let agents = &mut self.agents;
        match event {
            AgentEvent::Call(call) => agents.waiting.push_back(Waiting { call, card: None }),
            AgentEvent::Cancelled {
                connection,
                request,
            } => {
                agents
                    .waiting
                    .retain(|waiting| !waiting.call.is(connection, &request));
                agents
                    .running
                    .retain(|_, running| !running.call.is(connection, &request));
            }
            AgentEvent::Gone(connection) => {
                agents
                    .waiting
                    .retain(|waiting| waiting.call.connection() != connection);
                agents
                    .running
                    .retain(|_, running| running.call.connection() != connection);
            }
        }
        self.next_agent_call(window, cx);
        cx.notify();
    }

    /// Runs the oldest waiting call when it may run at once, or makes it
    /// the card. Only while nothing runs, so the call is read against the
    /// Session it would run on.
    pub(super) fn next_agent_call(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.idle() {
            return;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let Some(front) = self.agents.waiting.front_mut() else {
            return;
        };
        if front.card.is_some() {
            return;
        }
        let source = &front.call.source;
        let Some(hold) = stages::agent_hold(&snapshot.engine_state, source) else {
            if let Some(waiting) = self.agents.waiting.pop_front() {
                self.run_for_agent(waiting.call, None, window, cx);
            }
            return;
        };
        let has_effects = stages::changer(&snapshot.engine_state, source).is_some();
        front.card = Some(Card {
            lines: crate::ui::editor::highlight_lines(&snapshot, source),
            reason: hold.reason(),
            has_effects,
            effects: None,
            editing: false,
        });
        // The card shows what the source would change from the start.
        if has_effects {
            self.toggle_card_effects(cx);
        }
        cx.notify();
    }

    /// Runs `call` as an Entry marked Agent, or what the person edited it
    /// to.
    fn run_for_agent(
        &mut self,
        call: Call,
        edited: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = edited.clone().unwrap_or_else(|| call.source.clone());
        let id = self.push_entry(&source, true);
        self.engine.eval_unrecorded(id, source);
        self.agents.running.insert(id, Running { call, edited });
        self.start_ticker(window, cx);
        cx.notify();
    }

    /// Answers the agent whose call `entry` ran, then takes up the next
    /// call.
    pub(super) fn after_agent_entry(
        &mut self,
        entry: EntryId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(running) = self.agents.running.remove(&entry) {
            self.answer(running, entry, cx);
        }
        // What the card's source would change may differ now.
        if self.card().is_some_and(|card| card.effects.is_some()) {
            self.toggle_card_effects(cx);
            self.toggle_card_effects(cx);
        }
        self.next_agent_call(window, cx);
    }

    /// Answers every running call, whose Entries won't finish now.
    pub(super) fn abandon_agent_calls(&mut self) {
        for (_, running) in self.agents.running.drain() {
            running.call.answer(ABANDONED, true);
        }
    }

    /// Sends the agent what `entry` showed: values as NUON, the rest as
    /// text.
    fn answer(&self, running: Running, entry: EntryId, cx: &mut Context<Self>) {
        let shown = self.position(entry).map(|index| &self.entries[index]);
        let kept: Vec<Kept> = shown
            .map(|entry| {
                entry
                    .blocks
                    .iter()
                    .filter_map(|block| Kept::of(block, cx))
                    .collect()
            })
            .unwrap_or_default();
        let status = shown.map(|entry| entry.state);
        let failed = !matches!(
            status,
            Some(EntryState::Done {
                status: Status::Done,
                exit_code: 0,
                ..
            })
        );
        let stopped = matches!(
            status,
            Some(EntryState::Done {
                status: Status::Interrupted,
                ..
            })
        );
        let Some(snapshot) = self.snapshot.clone() else {
            running.call.answer(NO_OUTPUT, failed);
            return;
        };
        // Values become NUON off the UI thread, as a notebook's do.
        cx.background_spawn(async move {
            let outputs: Vec<String> = kept
                .into_iter()
                .map(|kept| kept.into_output(&snapshot).text().to_string())
                .collect();
            let mut text = outputs.join("\n");
            if text.is_empty() {
                text = NO_OUTPUT.to_string();
            }
            if stopped {
                text.push_str("\n\n(The person stopped it.)");
            }
            if let Some(source) = &running.edited {
                text = format!("The person ran this in its place:\n{source}\n\n{text}");
            }
            running.call.answer(&text, failed);
        })
        .detach();
    }

    fn card(&self) -> Option<&Card> {
        self.agents.waiting.front()?.card.as_ref()
    }

    fn card_mut(&mut self) -> Option<&mut Card> {
        self.agents.waiting.front_mut()?.card.as_mut()
    }

    /// Opens or closes the card's Effects panel.
    fn toggle_card_effects(&mut self, cx: &mut Context<Self>) {
        let Some(card) = self.card_mut() else {
            return;
        };
        if card.effects.take().is_none()
            && let Some(source) = self.agents.waiting.front().map(|w| w.call.source.clone())
        {
            let view = self.effects_view(source, |this, cx| this.toggle_card_effects(cx), None, cx);
            if let Some(card) = self.card_mut() {
                card.effects = view;
            }
        }
        cx.notify();
    }

    /// Runs the card's call as the agent sent it, or declines it.
    fn decide(&mut self, run: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(waiting) = self.agents.waiting.pop_front() else {
            return;
        };
        if waiting.card.is_some_and(|card| card.editing) {
            self.editor
                .update(cx, |editor, cx| editor.set_text("", window, cx));
        }
        if run {
            self.run_for_agent(waiting.call, None, window, cx);
        } else {
            waiting.call.answer(DECLINED, true);
        }
        self.next_agent_call(window, cx);
        cx.notify();
    }

    /// Puts the card's source in the Prompt Editor, where Enter runs what
    /// the person makes of it in the agent's place.
    fn edit_agent_call(&mut self, editing: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.card_mut() else {
            return;
        };
        card.editing = editing;
        let text = match (editing, self.agents.waiting.front()) {
            (true, Some(waiting)) => waiting.call.source.clone(),
            (true, None) | (false, _) => String::new(),
        };
        self.set_prompt(&text, window, cx);
        cx.notify();
    }

    /// Runs `source` for the agent when the person is editing its call.
    ///
    /// # Returns
    ///
    /// Whether it did, so Enter does nothing else.
    pub(super) fn submit_agent_edit(
        &mut self,
        source: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.card().is_some_and(|card| card.editing) {
            return false;
        }
        let Some(waiting) = self.agents.waiting.pop_front() else {
            return false;
        };
        let source = source.trim_end();
        let edited = (source != waiting.call.source.trim_end()).then(|| source.to_string());
        self.run_for_agent(waiting.call, edited, window, cx);
        true
    }

    /// The card above the Prompt Editor for the oldest call waiting for
    /// the person.
    pub(super) fn agent_card(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let card = self.card()?;
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let title = match self.agents.waiting.len() - 1 {
            0 => "An agent asks to run".to_string(),
            more => format!("An agent asks to run \u{00b7} {more} more waiting"),
        };
        let button = |id: &'static str, label: &'static str| Button::new(id).xsmall().label(label);
        let buttons: Vec<AnyElement> = if card.editing {
            vec![
                div()
                    .text_color(palette.muted)
                    .child("Enter runs your version for the agent")
                    .into_any_element(),
                button("agent-stop-editing", "Stop Editing")
                    .ghost()
                    .on_click(
                        cx.listener(|this, _, window, cx| this.edit_agent_call(false, window, cx)),
                    )
                    .into_any_element(),
                button("agent-decline", "Decline")
                    .ghost()
                    .on_click(cx.listener(|this, _, window, cx| this.decide(false, window, cx)))
                    .into_any_element(),
            ]
        } else {
            let effects = card.has_effects.then(|| {
                Button::new("agent-effects")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(gpui::assets::IconName::Zap))
                    .label("Effects")
                    .selected(card.effects.is_some())
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_card_effects(cx)))
                    .into_any_element()
            });
            effects
                .into_iter()
                .chain([
                    button("agent-run", "Run")
                        .primary()
                        .tooltip("Run it as the agent sent it")
                        .on_click(cx.listener(|this, _, window, cx| this.decide(true, window, cx)))
                        .into_any_element(),
                    button("agent-edit", "Edit")
                        .ghost()
                        .tooltip("Change it in the Prompt Editor, then run your version")
                        .on_click(
                            cx.listener(|this, _, window, cx| {
                                this.edit_agent_call(true, window, cx)
                            }),
                        )
                        .into_any_element(),
                    button("agent-decline", "Decline")
                        .ghost()
                        .tooltip("Don't run it, and tell the agent so")
                        .on_click(cx.listener(|this, _, window, cx| this.decide(false, window, cx)))
                        .into_any_element(),
                ])
                .collect()
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded(px(6.))
                .border_1()
                .border_color(palette.accent)
                .bg(palette.accent_soft)
                .text_size(look.font_size * 0.86)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(gpui::assets::IconName::Bot)
                                .small()
                                .text_color(palette.accent),
                        )
                        .child(div().flex_1().text_color(palette.ink).child(title))
                        .children(buttons),
                )
                .child(
                    div()
                        .mono_text(&look)
                        .text_size(look.font_size)
                        .child(self.render_lines("agent-card", &card.lines, &look)),
                )
                .child(div().text_color(palette.muted).child(card.reason.clone()))
                .children(card.effects.clone().map(|panel| {
                    div()
                        .id("agent-effects-panel")
                        .max_h(window.viewport_size().height * EFFECTS_SHARE)
                        .overflow_y_scroll()
                        .child(panel)
                }))
                .into_any_element(),
        )
    }

    /// The mark on an Entry an agent ran.
    pub(super) fn agent_badge(from_agent: bool, look: &Look) -> Option<AnyElement> {
        from_agent.then(|| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .text_color(look.palette.accent)
                .child(Icon::new(gpui::assets::IconName::Bot).xsmall())
                .child("Agent")
                .into_any_element()
        })
    }
}
