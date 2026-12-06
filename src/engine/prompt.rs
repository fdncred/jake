//! The prompt, drawn from Nushell's shared prompt state as `nu` draws it,
//! including what background jobs push with `commandline set-prompt`.

use std::sync::{Arc, PoisonError};

use nu_protocol::engine::{EngineState, PromptContents, Stack};

use super::{Bridge, EngineEvent, Prompt};
use crate::ansi;
use crate::model::Line;

/// The indicator `nu` shows when none renders.
const DEFAULT_INDICATOR: &str = "> ";

/// Starts a new prompt, before the hooks that prepare it run. A background
/// job those hooks start may push its segments before the prompt itself is
/// evaluated; Nushell keeps them from here on.
///
/// # Arguments
///
/// * `engine_state` - The session's engine.
pub(crate) fn begin(engine_state: &EngineState) {
    let first_job = engine_state
        .jobs
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .next_id();
    engine_state.prompt_state.begin_update(first_job);
}

/// Evaluates the prompt for the next Entry, and sends the UI every later
/// change a background job pushes to it.
///
/// A deprecated `$env.PROMPT_*` variable still wins over its
/// `$env.config.prompt` key, as in `nu`.
///
/// # Arguments
///
/// * `engine_state` - The session's engine.
/// * `stack` - The session's stack, which holds the config and environment.
/// * `bridge` - Where pushed prompts go.
///
/// # Returns
///
/// The styled prompt. A part that fails to render falls back to what `nu`
/// shows without one, so a broken prompt never blocks the REPL.
pub(crate) fn update(engine_state: &EngineState, stack: &Stack, bridge: &Arc<Bridge>) -> Prompt {
    let config = stack.get_config(engine_state);
    nu_cli::update_prompt(&config, engine_state, stack);
    let cwd = cwd(engine_state, stack);
    listen_for_pushes(engine_state, bridge, cwd.clone());
    from_contents(&engine_state.prompt_state.contents(), &cwd)
}

/// The prompt as it stands now, background jobs' pushes included.
///
/// A job may push between [`update`] and the moment the UI receives the
/// prompt it returned; the UI then needs this newer one.
///
/// # Arguments
///
/// * `engine_state` - The session's engine.
/// * `stack` - The session's stack.
///
/// # Returns
///
/// The styled prompt.
pub(crate) fn latest(engine_state: &EngineState, stack: &Stack) -> Prompt {
    from_contents(
        &engine_state.prompt_state.contents(),
        &cwd(engine_state, stack),
    )
}

/// The working directory, the left prompt when none is configured.
fn cwd(engine_state: &EngineState, stack: &Stack) -> Arc<str> {
    engine_state
        .cwd(Some(stack))
        .map(|path| path.display().to_string())
        .unwrap_or_default()
        .into()
}

/// Sends the UI the prompt each time a background job pushes to it.
///
/// As in `nu`, the listener is installed only while a job thread runs, under
/// the jobs lock; the last job thread to end removes it.
fn listen_for_pushes(engine_state: &EngineState, bridge: &Arc<Bridge>, cwd: Arc<str>) {
    let jobs = engine_state
        .jobs
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let listener = jobs.has_thread_jobs().then(|| {
        // `Weak` handles: the prompt state owns this closure, so strong ones
        // would keep both alive in a cycle after the session ends.
        let state = Arc::downgrade(&engine_state.prompt_state);
        let bridge = Arc::downgrade(bridge);
        Arc::new(move || {
            if let (Some(state), Some(bridge)) = (state.upgrade(), bridge.upgrade()) {
                let prompt = from_contents(&state.contents(), &cwd);
                bridge.send(EngineEvent::Prompt(Box::new(prompt)));
            }
        }) as Arc<dyn Fn() + Send + Sync>
    });
    engine_state.prompt_state.set_repainter(listener);
}

/// The prompt as jake draws it, from the strings Nushell rendered.
fn from_contents(contents: &PromptContents, cwd: &str) -> Prompt {
    let left = contents.left.as_deref().unwrap_or(cwd);
    let indicator = contents.indicator.as_deref().unwrap_or(DEFAULT_INDICATOR);
    let (left, indicator) = join(ansi::parse(left), ansi::parse(indicator));
    Prompt {
        left,
        right: ansi::parse(contents.right.as_deref().unwrap_or_default()),
        indicator,
    }
}

/// `nu` prints the left prompt and the indicator as one string, and input
/// follows its last line. Splits that string the way jake lays it out: every
/// line but the last above the input, and the last line in front of it.
fn join(mut left: Vec<Line>, indicator: Vec<Line>) -> (Vec<Line>, Line) {
    let mut lines = indicator.into_iter();
    let last = lines.next_back().unwrap_or_default();
    if let Some(first) = lines.next() {
        match left.last_mut() {
            Some(line) => line.extend(first),
            None => left.push(first),
        }
    }
    left.extend(lines);
    (left, last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::plain_text;

    #[test]
    fn a_leading_newline_puts_the_indicator_alone_before_the_input() {
        let (left, indicator) = join(ansi::parse("~/src"), ansi::parse("\n> "));

        assert_eq!(plain_text(&left), "~/src");
        assert_eq!(plain_text(&[indicator]), "> ");
    }

    #[test]
    fn indicator_lines_before_the_last_continue_the_left_prompt() {
        let (left, indicator) = join(ansi::parse("~/src"), ansi::parse(" main\nnext\n> "));

        assert_eq!(plain_text(&left), "~/src main\nnext");
        assert_eq!(plain_text(&[indicator]), "> ");
    }

    #[test]
    fn an_unset_left_prompt_shows_the_directory() {
        let prompt = from_contents(&PromptContents::default(), "/work");

        assert_eq!(plain_text(&prompt.left), "/work");
        assert_eq!(plain_text(&[prompt.indicator]), "> ");
    }
}
