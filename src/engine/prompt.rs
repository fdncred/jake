//! The prompt, drawn from Nushell's shared prompt state as `nu` draws it,
//! including what background jobs push with `commandline set-prompt`.

use std::path::Path;
use std::sync::{Arc, PoisonError};

use nu_cli::NushellPrompt;
use nu_protocol::engine::{EngineState, PromptContents, Stack};
// `as _` brings the trait's methods into scope without its name, which would
// clash with jake's own `Prompt`.
use reedline::{Color, Prompt as _, PromptEditMode};

use super::{Bridge, EngineEvent, ModalIndicators, Prompt};
use crate::ansi;
use crate::model::Line;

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

/// What `nu` shows for each part of the prompt that nothing sets or that fails
/// to render: the directory, the time and `> `. Under `nu -n` that is all of
/// it.
///
/// Make it once for each prompt. The time in it would otherwise make a prompt
/// drawn again a second later look like one a background job changed.
///
/// # Arguments
///
/// * `engine_state` - The session's engine.
/// * `stack` - The session's stack, which holds the config and environment.
///
/// # Returns
///
/// The left and right prompt, in `nu`'s colors unless the config turns colors
/// off, and the indicator.
pub(crate) fn fallback(engine_state: &EngineState, stack: &Stack) -> PromptContents {
    // With nothing set, this is `nu`'s own fallback. Its directory is the
    // process's, which a Session's `cd` doesn't change, so only that is
    // jake's.
    let unset = NushellPrompt::shared(Arc::default());
    let cwd = engine_state
        .cwd(Some(stack))
        .map(|cwd| shorten_home(cwd.as_ref(), dirs::home_dir().as_deref()))
        .unwrap_or_default();
    let colored = stack
        .get_config(engine_state)
        .use_ansi_coloring
        .get(engine_state);
    let paint = |color: Color, text: &str| -> Arc<str> {
        match colored {
            true => color.paint(text).to_string().into(),
            false => text.into(),
        }
    };
    PromptContents {
        left: Some(paint(unset.get_prompt_color(), &cwd)),
        right: Some(paint(
            unset.get_prompt_right_color(),
            &unset.render_prompt_right(),
        )),
        indicator: Some(
            unset
                .render_prompt_indicator(PromptEditMode::Default)
                .into(),
        ),
        ..PromptContents::default()
    }
}

/// `path` with the home directory at its start written as `~`.
fn shorten_home(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        // Joining an empty path would leave a slash after the `~`.
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => path.display().to_string(),
    }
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
/// * `fallback` - The parts to show where the prompt has none; see
///   [`fallback`].
///
/// # Returns
///
/// The styled prompt. A part that fails to render falls back to what `nu`
/// shows without one, so a broken prompt never blocks the REPL.
pub(crate) fn update(
    engine_state: &EngineState,
    stack: &Stack,
    bridge: &Arc<Bridge>,
    fallback: &PromptContents,
) -> Prompt {
    let config = stack.get_config(engine_state);
    nu_cli::update_prompt(&config, engine_state, stack);
    listen_for_pushes(engine_state, bridge, fallback.clone());
    latest(engine_state, fallback)
}

/// The prompt as it stands now, background jobs' pushes included.
///
/// A job may push between [`update`] and the moment the UI receives the
/// prompt it returned; the UI then needs this newer one.
///
/// # Arguments
///
/// * `engine_state` - The session's engine.
/// * `fallback` - The fallback [`update`] drew the prompt with.
///
/// # Returns
///
/// The styled prompt.
pub(crate) fn latest(engine_state: &EngineState, fallback: &PromptContents) -> Prompt {
    from_contents(&engine_state.prompt_state.contents(), fallback)
}

/// Sends the UI the prompt each time a background job pushes to it.
///
/// As in `nu`, the listener is installed only while a job thread runs, under
/// the jobs lock; the last job thread to end removes it.
fn listen_for_pushes(engine_state: &EngineState, bridge: &Arc<Bridge>, fallback: PromptContents) {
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
                let prompt = from_contents(&state.contents(), &fallback);
                bridge.send(EngineEvent::Prompt(Box::new(prompt)));
            }
        }) as Arc<dyn Fn() + Send + Sync>
    });
    engine_state.prompt_state.set_repainter(listener);
}

/// The prompt as jake draws it, from the strings Nushell rendered and, for
/// those it has none of, `fallback`'s.
fn from_contents(contents: &PromptContents, fallback: &PromptContents) -> Prompt {
    let contents = fallback.overridden_by(contents);
    let lines = |part: Option<Arc<str>>| ansi::parse(part.as_deref().unwrap_or_default());
    let (left, indicator) = join(lines(contents.left), lines(contents.indicator));
    // `nu`'s own defaults for the parts the config leaves unset.
    let last_line = |part: Option<Arc<str>>, unset: &str| {
        ansi::parse(part.as_deref().unwrap_or(unset))
            .pop()
            .unwrap_or_default()
    };
    Prompt {
        left,
        right: lines(contents.right),
        indicator,
        modal: ModalIndicators {
            insert: last_line(contents.vi_insert, "> "),
            normal: last_line(contents.vi_normal, ": "),
            visual: last_line(contents.vi_visual, "+ "),
        },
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
    fn modal_indicators_default_as_in_nu() {
        let contents = PromptContents {
            vi_normal: Some("N> ".into()),
            ..PromptContents::default()
        };

        let prompt = from_contents(&contents, &PromptContents::default());

        assert_eq!(plain_text(&[prompt.modal.insert]), "> ");
        assert_eq!(plain_text(&[prompt.modal.normal]), "N> ");
        assert_eq!(plain_text(&[prompt.modal.visual]), "+ ");
    }

    #[test]
    fn only_the_unset_parts_fall_back() {
        let contents = PromptContents {
            right: Some("main".into()),
            ..PromptContents::default()
        };
        let fallback = PromptContents {
            left: Some("/work".into()),
            right: Some("noon".into()),
            indicator: Some("> ".into()),
            ..PromptContents::default()
        };

        let prompt = from_contents(&contents, &fallback);

        assert_eq!(plain_text(&prompt.left), "/work");
        assert_eq!(plain_text(&prompt.right), "main");
        assert_eq!(plain_text(&[prompt.indicator]), "> ");
    }

    #[test]
    fn only_whole_folder_names_shorten_to_the_home_directory() {
        let shorten = |path: &str| shorten_home(Path::new(path), Some(Path::new("/home/ann")));
        let in_home = Path::new("~").join("src").display().to_string();

        assert_eq!(shorten("/home/ann"), "~");
        assert_eq!(shorten("/home/ann/src"), in_home);
        assert_eq!(shorten("/home/anna"), "/home/anna");
        assert_eq!(shorten_home(Path::new("/srv"), None), "/srv");
    }
}
