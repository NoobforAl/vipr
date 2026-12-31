//! "Cloud AI (OpenRouter)" in Settings: the user's own API key, the warning they accept before anything is sent,
//! and which AI job runs on which OpenRouter model. Every job runs on this computer unless the user moves it here.

use std::fmt;

use engine::openrouter::{self, Client, KeyInfo, RemoteModel, WARNING_VERSION};
use engine::settings::{AiTask, Settings};
use iced::widget::{checkbox, combo_box, scrollable, space, text_input, toggler};
use iced::{Alignment, Element, Length, Task};

use crate::i18n::{column, container, row, text, tr};
use crate::import_ui::on_thread;
use crate::kbutton::button;
use crate::out::Out;
use crate::theme::{self, Tokens};
use crate::{icons, secret, semibold};

/// Where the key is kept, in the words of this system.
const STORE_NAME: &str = if cfg!(windows) {
    "Windows Credential Manager"
} else if cfg!(target_os = "macos") {
    "the macOS Keychain"
} else {
    "the system keyring"
};

/// A model in the picker. The id is part of the text, so typing it finds the model too.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelChoice(pub RemoteModel);

impl fmt::Display for ModelChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let m = &self.0;
        if m.name.is_empty() {
            write!(f, "{}", m.id)
        } else {
            write!(f, "{}  ({})", m.name, m.id)
        }
    }
}

#[derive(Debug, Clone, Default)]
enum Check {
    #[default]
    NotRun,
    Running,
    Ok(KeyInfo),
    Failed(String),
}

#[derive(Debug, Clone, Default)]
enum Models {
    #[default]
    NotLoaded,
    Loading,
    Loaded(Vec<RemoteModel>),
    Failed(String),
}

#[derive(Default)]
pub struct State {
    /// The saved key, masked. `None` when no key is saved.
    saved: Option<String>,
    /// The credential store could not be read.
    store_error: Option<String>,
    /// The key box is open.
    editing: bool,
    typed: String,
    /// The warning is open over Settings.
    warning: bool,
    ticked: bool,
    /// "Remove" was pressed and waits for a yes: the key can't be read back once it is gone.
    confirm_remove: bool,
    check: Check,
    models: Models,
    picker: combo_box::State<ModelChoice>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    EditKey,
    KeyTyped(String),
    CancelEdit,
    SaveKey,
    ReadWarning,
    Tick(bool),
    Accept,
    Decline,
    AskRemoveKey,
    KeepKey,
    RemoveKey,
    TestKey,
    Tested(Result<KeyInfo, String>),
    LoadModels,
    ModelsLoaded(Result<Vec<RemoteModel>, String>),
    UseRemote(AiTask, bool),
    Pick(AiTask, ModelChoice),
    NoTraining(bool),
}

/// Reads whether a key is saved. The key itself is not kept in memory, only its masked form.
pub fn init(state: &mut State) {
    match secret::load() {
        Ok(key) => state.saved = key.map(|k| openrouter::masked(&k)),
        Err(e) => state.store_error = Some(e),
    }
}

pub fn is_warning_open(state: &State) -> bool {
    state.warning
}

/// Whether a key is saved and the current warning accepted, so jobs may be moved to OpenRouter.
fn ready(state: &State, settings: &Settings) -> bool {
    state.saved.is_some() && settings.openrouter_accepted == Some(WARNING_VERSION)
}

/// An AI job's name in the interface language.
pub fn task_label(task: AiTask) -> &'static str {
    match task {
        AiTask::Cleanup => tr!("Text cleanup"),
        AiTask::Translate => tr!("Translation"),
        AiTask::Compare => tr!("Comparing subtitles"),
        AiTask::Chapters => tr!("Chapters"),
    }
}

/// What went wrong with OpenRouter, in the interface language.
pub fn api_error_text(e: &openrouter::ApiError) -> String {
    use openrouter::ApiError;
    match e {
        ApiError::BadKey => tr!(
            "OpenRouter did not accept the API key. Check it in Settings, or make a new one on openrouter.ai."
        )
        .to_string(),
        ApiError::NoCredit => tr!(
            "Your OpenRouter account has no credit left. Add credit on openrouter.ai, or switch the task back to this computer."
        )
        .to_string(),
        ApiError::RateLimited => {
            tr!("OpenRouter is limiting how fast requests can be made. Try again in a minute.").to_string()
        }
        ApiError::ModelUnavailable(m) => tr!(
            "The OpenRouter model is not available ({m}). Pick another model in Settings."
        ),
        ApiError::TooLong => tr!("The text was too long for the OpenRouter model.").to_string(),
        ApiError::BadReply(m) => tr!("OpenRouter sent an answer that could not be read ({m})."),
        ApiError::Server(m) => tr!("OpenRouter or the model's provider had a problem ({m})."),
        ApiError::Network(m) => tr!("Could not reach OpenRouter ({m}). Check the internet connection."),
    }
}

/// Runs `call` with a client for the saved key, on its own thread.
fn with_key<T: Send + 'static>(
    call: impl FnOnce(Client) -> Result<T, openrouter::ApiError> + Send + 'static,
    done: impl Fn(Result<T, String>) -> Msg + Send + 'static,
) -> Task<Msg> {
    Task::perform(
        on_thread(move || {
            let key = secret::load()?.ok_or(tr!("No OpenRouter key is saved."))?;
            let client = Client::new(&key, true).map_err(|e| api_error_text(&e))?;
            call(client).map_err(|e| api_error_text(&e))
        }),
        done,
    )
}

fn test_key(state: &mut State) -> Task<Msg> {
    state.check = Check::Running;
    with_key(|c| c.key_info(), Msg::Tested)
}

fn load_models(state: &mut State) -> Task<Msg> {
    state.models = Models::Loading;
    with_key(|c| c.models(), Msg::ModelsLoaded)
}

/// Saves the typed key in the credential store, then checks it and fetches the model list.
fn store_typed(state: &mut State) -> (Task<Msg>, Out) {
    let key = state.typed.trim().to_string();
    match secret::store(&key) {
        Ok(()) => {
            state.saved = Some(openrouter::masked(&key));
            state.store_error = None;
            state.editing = false;
            state.typed.clear();
            let test = test_key(state);
            let models = load_models(state);
            (Task::batch([test, models]), Out::None)
        }
        Err(e) => (
            Task::none(),
            Out::Alert(tr!("The key could not be saved in {STORE_NAME}: {e}")),
        ),
    }
}

/// `settings` changes here are saved by `main.rs`, which compares them before and after.
pub fn update(state: &mut State, msg: Msg, settings: &mut Settings) -> (Task<Msg>, Out) {
    let task = match msg {
        Msg::EditKey => {
            state.confirm_remove = false;
            state.editing = true;
            state.typed.clear();
            Task::none()
        }
        Msg::KeyTyped(typed) => {
            state.typed = typed;
            Task::none()
        }
        Msg::CancelEdit => {
            state.editing = false;
            state.typed.clear();
            Task::none()
        }
        Msg::SaveKey => {
            if state.typed.trim().is_empty() {
                return (Task::none(), Out::None);
            }
            if settings.openrouter_accepted == Some(WARNING_VERSION) {
                return store_typed(state);
            }
            state.warning = true;
            state.ticked = false;
            Task::none()
        }
        Msg::ReadWarning => {
            state.warning = true;
            state.ticked = false;
            Task::none()
        }
        Msg::Tick(on) => {
            state.ticked = on;
            Task::none()
        }
        Msg::Accept => {
            if !state.ticked {
                return (Task::none(), Out::None);
            }
            settings.openrouter_accepted = Some(WARNING_VERSION);
            state.warning = false;
            state.ticked = false;
            if !state.typed.trim().is_empty() {
                return store_typed(state);
            }
            Task::none()
        }
        Msg::Decline => {
            state.warning = false;
            state.ticked = false;
            Task::none()
        }
        Msg::AskRemoveKey => {
            state.confirm_remove = true;
            Task::none()
        }
        Msg::KeepKey => {
            state.confirm_remove = false;
            Task::none()
        }
        Msg::RemoveKey => {
            state.confirm_remove = false;
            return match secret::remove() {
                Ok(()) => {
                    state.saved = None;
                    state.check = Check::NotRun;
                    // nothing can reach OpenRouter without a key, so every job is back on this computer
                    settings.remote_models.clear();
                    (
                        Task::none(),
                        Out::Notice(
                            tr!("The OpenRouter key was removed. Every AI job runs on this computer again.").into(),
                        ),
                    )
                }
                Err(e) => (
                    Task::none(),
                    Out::Alert(tr!("The key could not be removed from {STORE_NAME}: {e}")),
                ),
            };
        }
        Msg::TestKey => test_key(state),
        Msg::Tested(result) => {
            state.check = match result {
                Ok(info) => Check::Ok(info),
                Err(e) => Check::Failed(e),
            };
            Task::none()
        }
        Msg::LoadModels => load_models(state),
        Msg::ModelsLoaded(result) => {
            state.models = match result {
                Ok(list) => {
                    state.picker =
                        combo_box::State::new(list.iter().cloned().map(ModelChoice).collect());
                    Models::Loaded(list)
                }
                Err(e) => Models::Failed(e),
            };
            Task::none()
        }
        Msg::UseRemote(task, on) => {
            if !on {
                settings.remote_models.remove(&task);
                return (Task::none(), Out::None);
            }
            if !ready(state, settings) {
                return (Task::none(), Out::None);
            }
            // an empty id means "OpenRouter, model not picked yet": the job stays local until one is picked
            settings.remote_models.entry(task).or_default();
            match state.models {
                Models::NotLoaded | Models::Failed(_) => load_models(state),
                _ => Task::none(),
            }
        }
        Msg::Pick(task, choice) => {
            settings.remote_models.insert(task, choice.0.id);
            Task::none()
        }
        Msg::NoTraining(on) => {
            settings.openrouter_no_training = on;
            Task::none()
        }
    };
    (task, Out::None)
}

fn small<'a>(s: impl text::IntoFragment<'a>, color: iced::Color) -> iced::widget::Text<'a> {
    text(s).size(12).color(color)
}

fn key_rows<'a>(state: &'a State, t: Tokens) -> Element<'a, Msg> {
    let mut col = column![].spacing(8);
    match (&state.saved, state.editing) {
        (Some(masked), false) => {
            col = col.push(
                row![
                    icons::icon(icons::CHECK, 16.0, t.ok),
                    column![
                        text(tr!("Key saved: {masked}")).size(13).color(t.text),
                        small(tr!("Kept in {STORE_NAME}, not in any ViPr file."), t.muted),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    button(text(tr!("Test")).size(13))
                        .padding([7, 12])
                        .style(theme::outline_btn(t))
                        .on_press_maybe(
                            (!matches!(state.check, Check::Running)).then_some(Msg::TestKey)
                        ),
                    button(text(tr!("Replace")).size(13))
                        .padding([7, 12])
                        .style(theme::outline_btn(t))
                        .on_press(Msg::EditKey),
                    button(text(tr!("Remove")).size(13))
                        .padding([7, 12])
                        .style(theme::outline_btn(t))
                        .on_press(Msg::AskRemoveKey),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
            if state.confirm_remove {
                col = col.push(
                    row![
                        text(tr!(
                            "Remove the saved key? Every AI job will run on this computer again."
                        ))
                        .size(13)
                        .color(t.warn)
                        .width(Length::Fill),
                        button(text(tr!("Remove")).size(13))
                            .padding([7, 12])
                            .style(theme::outline_btn(t))
                            .on_press(Msg::RemoveKey),
                        button(text(tr!("Keep")).size(13))
                            .padding([7, 12])
                            .style(theme::outline_btn(t))
                            .on_press(Msg::KeepKey),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                );
            }
        }
        _ => {
            let typed = !state.typed.trim().is_empty();
            let mut buttons: Vec<Element<'a, Msg>> = vec![
                button(text(tr!("Save key")).size(13))
                    .padding([7, 12])
                    .style(theme::primary(t))
                    .on_press_maybe(typed.then_some(Msg::SaveKey))
                    .into(),
            ];
            if state.saved.is_some() {
                buttons.push(
                    button(text(tr!("Cancel")).size(13))
                        .padding([7, 12])
                        .style(theme::ghost(t))
                        .on_press(Msg::CancelEdit)
                        .into(),
                );
            }
            col = col.push(
                row![
                    text_input(
                        tr!("Paste your OpenRouter API key (sk-or-...)"),
                        &state.typed
                    )
                    .secure(true)
                    .on_input(Msg::KeyTyped)
                    .on_submit(Msg::SaveKey)
                    .size(13)
                    .padding(8)
                    .style(theme::input(t)),
                    row(buttons).spacing(8),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
            col = col.push(small(
                tr!("Make a key on openrouter.ai under Keys. You can give it a spending limit there."),
                t.muted,
            ));
        }
    }
    match &state.check {
        Check::NotRun => {}
        Check::Running => {
            col = col.push(small(tr!("Checking the key with OpenRouter..."), t.muted))
        }
        Check::Ok(info) => {
            let left = match info.limit_remaining {
                Some(l) => tr!(" ${l:.2} left on this key."),
                None => String::new(),
            };
            col = col.push(small(
                tr!(
                    "The key works. Spent with it so far: ${0:.2}.{left}",
                    info.usage
                ),
                t.ok,
            ));
        }
        Check::Failed(e) => col = col.push(small(e.clone(), t.bad)),
    }
    if let Some(e) = &state.store_error {
        col = col.push(small(tr!("{STORE_NAME} could not be read: {e}"), t.bad));
    }
    col.into()
}

fn task_row<'a>(
    state: &'a State,
    settings: &'a Settings,
    task: AiTask,
    t: Tokens,
) -> Element<'a, Msg> {
    let chosen = settings.remote_models.get(&task);
    let remote = chosen.is_some();
    let seg = |label: &'static str, on: bool| {
        button(text(label).size(13))
            .padding([6, 12])
            .style(theme::segment(t, remote == on))
            .on_press(Msg::UseRemote(task, on))
    };
    let mut col = column![
        row![
            text(task_label(task))
                .size(14)
                .color(t.text)
                .width(Length::Fill),
            row![seg(tr!("This computer"), false), seg("OpenRouter", true)].spacing(6),
        ]
        .align_y(Alignment::Center)
    ]
    .spacing(6);
    if let Some(id) = chosen {
        let selected = match &state.models {
            Models::Loaded(list) => list.iter().find(|m| &m.id == id).cloned(),
            _ => None,
        };
        let shown = selected.clone().or_else(|| {
            (!id.is_empty()).then(|| RemoteModel {
                id: id.clone(),
                name: String::new(),
                context_length: 0,
                prompt_price: None,
                completion_price: None,
            })
        });
        let choice = shown.map(ModelChoice);
        col = col.push(
            combo_box(
                &state.picker,
                tr!("Pick a model (type to search)"),
                choice.as_ref(),
                move |c| Msg::Pick(task, c),
            )
            .size(13)
            .padding(8)
            .input_style(theme::input(t))
            .menu_style(theme::search_menu(t)),
        );
        col = col.push(match (&selected, id.is_empty()) {
            (_, true) => small(
                tr!("Pick a model. Until then this job runs on this computer."),
                t.warn,
            ),
            (Some(m), false) => {
                let mut info = m.price_text();
                if m.context_length > 0 {
                    info = tr!(
                        "{info}  -  reads up to {0} tokens at once",
                        m.context_length
                    );
                }
                small(info, t.muted)
            }
            (None, false) => small("", t.muted),
        });
    }
    col.into()
}

/// The body of the "Cloud AI (OpenRouter)" section.
pub fn view<'a>(state: &'a State, settings: &'a Settings, t: Tokens) -> Element<'a, Msg> {
    let mut col = column![
        small(
            tr!("Optional. Lets AI jobs use a cloud model from OpenRouter instead of the models on this computer. \
             Needs your own OpenRouter key and sends text over the internet; audio and video never leave this computer."),
            t.muted,
        ),
        key_rows(state, t),
    ]
    .spacing(14);

    if state.saved.is_some() && settings.openrouter_accepted != Some(WARNING_VERSION) {
        col = col.push(
            row![
                small(
                    tr!("Read and accept the warning before using OpenRouter."),
                    t.warn
                )
                .width(Length::Fill),
                button(text(tr!("Read the warning")).size(13))
                    .padding([7, 12])
                    .style(theme::outline_btn(t))
                    .on_press(Msg::ReadWarning),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }
    if ready(state, settings) {
        let mut jobs = column![
            text(tr!("Where each AI job runs"))
                .size(14)
                .font(semibold())
                .color(t.text)
        ]
        .spacing(12);
        for task in AiTask::ALL {
            jobs = jobs.push(task_row(state, settings, task, t));
        }
        match &state.models {
            Models::Loading => {
                jobs = jobs.push(small(tr!("Loading OpenRouter's model list..."), t.muted))
            }
            Models::Failed(e) => {
                jobs = jobs.push(
                    row![
                        small(tr!("The model list could not be loaded: {e}"), t.bad)
                            .width(Length::Fill),
                        button(text(tr!("Try again")).size(13))
                            .padding([7, 12])
                            .style(theme::outline_btn(t))
                            .on_press(Msg::LoadModels),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                );
            }
            Models::NotLoaded if !settings.remote_models.is_empty() => {
                jobs = jobs.push(
                    button(text(tr!("Load the model list")).size(13))
                        .padding([7, 12])
                        .style(theme::outline_btn(t))
                        .on_press(Msg::LoadModels),
                );
            }
            _ => {}
        }
        col = col.push(jobs);
        col = col.push(
            row![
                column![
                    text(tr!("Only providers that don't store or train on my text")).size(14).color(t.text),
                    small(
                        tr!("Recommended. Fewer models can be used; if a model refuses, turn this off at your own risk."),
                        t.muted,
                    ),
                ]
                .spacing(2)
                .width(Length::Fill),
                toggler(settings.openrouter_no_training).on_toggle(Msg::NoTraining),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        );
    }
    col.into()
}

fn point<'a>(
    icon: &'static str,
    color: iced::Color,
    title: &'a str,
    body: &'a str,
    t: Tokens,
) -> Element<'a, Msg> {
    row![
        icons::icon(icon, 18.0, color),
        column![
            text(title).size(14).font(semibold()).color(t.text),
            small(body, t.muted),
        ]
        .spacing(2)
        .width(Length::Fill),
    ]
    .spacing(12)
    .align_y(Alignment::Start)
    .into()
}

/// The warning shown before a key is first saved (and again whenever its content changes).
pub fn warning_view(state: &State, t: Tokens) -> Element<'_, Msg> {
    let store = tr!(
        "Anyone who has the key can spend your credit. ViPr keeps it in {STORE_NAME}. If it leaks, delete it on openrouter.ai."
    );
    let points = column![
                point(
                    icons::ALERT,
                    t.warn,
                    tr!("Your text leaves this computer"),
                    tr!("Transcripts, speaker names, project notes and glossary words are sent over the internet to OpenRouter \
                 and to the company that runs the model you pick."),
                    t,
                ),
                point(
                    icons::ALERT,
                    t.warn,
                    tr!("It may be stored or used for training"),
                    tr!("Depending on the provider, your text may be logged or used to train models. ViPr asks for providers that \
                 don't, but cannot guarantee it. Don't use cloud AI for confidential, medical, legal or other private recordings."),
                    t,
                ),
                point(
                    icons::ALERT,
                    t.warn,
                    tr!("You pay for every request"),
                    tr!("OpenRouter charges your account for each job. Long recordings and translations cost more, and prices \
                 change. Check a model's price before you pick it."),
                    t,
                ),
                column![
                    row![
                    icons::icon(icons::INFO, 18.0, t.accent),
                    column![
                        text(tr!("The key is like a password")).size(14).font(semibold()).color(t.text),
                        small(store, t.muted),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    ]
                    .spacing(12),
                ],
                point(
                    icons::CHECK,
                    t.ok,
                    tr!("Audio and video stay here"),
                    tr!("Only text is sent, and only for the jobs you move to OpenRouter. Everything else keeps running on this computer."),
                    t,
                ),
    ]
    .spacing(14)
    .padding(iced::Padding::ZERO.right(12));
    // on a short window the points scroll, and the box and buttons stay in view
    container(
        column![
            text(tr!("Before you use OpenRouter"))
                .size(22)
                .font(semibold())
                .color(t.text),
            scrollable(points)
                .height(Length::Fill)
                .style(theme::scroll(t)),
            checkbox(state.ticked)
                .label(tr!("I understand, and I want to use OpenRouter"))
                .on_toggle(Msg::Tick)
                .text_size(13),
            row![
                space::horizontal(),
                button(text(tr!("Cancel")).size(13))
                    .padding([8, 14])
                    .style(theme::outline_btn(t))
                    .on_press(Msg::Decline),
                button(text(tr!("Continue")).size(13))
                    .padding([8, 14])
                    .style(theme::primary(t))
                    .on_press_maybe(state.ticked.then_some(Msg::Accept)),
            ]
            .spacing(8),
        ]
        .spacing(14),
    )
    .padding(22)
    .max_width(540)
    .height(Length::Fill)
    .max_height(580.0)
    .style(theme::dialog(t))
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests type no key and have the model list already, so nothing here reaches the credential store or the
    /// network; the returned tasks are not needed.
    fn send(state: &mut State, msg: Msg, settings: &mut Settings) {
        let _ = update(state, msg, settings);
    }

    #[test]
    fn nothing_is_accepted_or_moved_without_ticking_the_warning() {
        let mut state = State {
            saved: Some("sk-or-v1…abcd".into()),
            ..State::default()
        };
        let mut settings = Settings::default();

        send(
            &mut state,
            Msg::UseRemote(AiTask::Cleanup, true),
            &mut settings,
        );
        assert!(
            settings.remote_models.is_empty(),
            "a job moved before the warning was accepted"
        );

        send(&mut state, Msg::ReadWarning, &mut settings);
        assert!(is_warning_open(&state));
        send(&mut state, Msg::Accept, &mut settings);
        assert_eq!(
            settings.openrouter_accepted, None,
            "accepted without the box ticked"
        );

        send(&mut state, Msg::Tick(true), &mut settings);
        send(&mut state, Msg::Accept, &mut settings);
        assert_eq!(settings.openrouter_accepted, Some(WARNING_VERSION));
        assert!(!is_warning_open(&state));
    }

    #[test]
    fn a_job_moved_to_openrouter_stays_local_until_a_model_is_picked() {
        let mut state = State {
            saved: Some("sk-or-v1…abcd".into()),
            models: Models::Loaded(Vec::new()),
            ..State::default()
        };
        let mut settings = Settings {
            openrouter_accepted: Some(WARNING_VERSION),
            ..Settings::default()
        };
        send(
            &mut state,
            Msg::UseRemote(AiTask::Translate, true),
            &mut settings,
        );
        assert!(settings.remote_models.contains_key(&AiTask::Translate));
        assert_eq!(settings.remote_model(AiTask::Translate), None);

        let model = RemoteModel {
            id: "openai/gpt-4o-mini".into(),
            name: "GPT-4o mini".into(),
            context_length: 128_000,
            prompt_price: Some(1.5e-7),
            completion_price: Some(6e-7),
        };
        send(
            &mut state,
            Msg::Pick(AiTask::Translate, ModelChoice(model)),
            &mut settings,
        );
        assert_eq!(
            settings.remote_model(AiTask::Translate),
            Some("openai/gpt-4o-mini")
        );

        send(
            &mut state,
            Msg::UseRemote(AiTask::Translate, false),
            &mut settings,
        );
        assert_eq!(settings.remote_model(AiTask::Translate), None);
    }

    #[test]
    fn the_picker_finds_a_model_by_its_id_too() {
        let m = RemoteModel {
            id: "anthropic/claude-haiku".into(),
            name: "Claude Haiku".into(),
            context_length: 0,
            prompt_price: None,
            completion_price: None,
        };
        assert_eq!(
            ModelChoice(m).to_string(),
            "Claude Haiku  (anthropic/claude-haiku)"
        );
    }
}
