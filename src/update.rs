//! When to look for a new version, whether to offer the one found, what the front end is told, and
//! the order of the installation steps. The updater itself and the App are used by the shell.

use std::ffi::OsStr;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::t;

/// An automatic check runs at most once in this many seconds.
pub const CHECK_INTERVAL_SECS: i64 = 86_400;

/// The update choices in settings.json; a file from before there were updates has none, and gets
/// the defaults.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct UpdateSettings {
    /// Look for a new version in the background after the start.
    pub auto_check: bool,
    /// The version the user chose to skip; a later version is offered again.
    pub skipped: Option<String>,
    /// When the last automatic check ran, in Unix seconds.
    pub last_check: Option<i64>,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check: true,
            skipped: None,
            last_check: None,
        }
    }
}

/// Whether to check automatically now. A last check in the future means the clock was ahead
/// then, so it does not wait for that time.
pub fn should_check(s: &UpdateSettings, now: i64) -> bool {
    s.auto_check
        && s.last_check
            .is_none_or(|last| last > now || now.saturating_sub(last) >= CHECK_INTERVAL_SECS)
}

/// Whether to offer the version found. A check the user asked for offers a skipped version too.
pub fn should_offer(s: &UpdateSettings, version: &str, manual: bool) -> bool {
    manual || s.skipped.as_deref() != Some(version)
}

/// Stands in tauri.conf.json for a public key that is not set. With it nothing is checked, and
/// the release workflow refuses to build (scripts/latest-json.mjs looks for the same text).
pub const PLACEHOLDER_PUBKEY: &str = "UPDATE-SIGNING-KEY-NOT-SET-YET";

/// Whether this build can update itself: it has a real public key to check the download with.
pub fn can_update(pubkey: Option<&str>) -> bool {
    pubkey.is_some_and(|key| !key.trim().is_empty() && key != PLACEHOLDER_PUBKEY)
}

/// Whether the program runs from the AppImage that `image` names (the variable APPIMAGE), mounted at
/// `mounted` (APPDIR). On Linux only that file can be replaced: without the variable the updater
/// would overwrite the running program itself, and a program started from another AppImage inherits
/// that one's variables.
pub fn runs_as_appimage(image: Option<&OsStr>, mounted: Option<&Path>, exe: &Path) -> bool {
    image.is_some_and(|i| !i.is_empty())
        && mounted.is_some_and(|m| !m.as_os_str().is_empty() && exe.starts_with(m))
}

/// Whether the program is inside an app bundle, as in Buy and Hold.app/Contents/MacOS. On macOS only
/// the bundle can be replaced: for a program elsewhere, such as in target/debug, the updater would put
/// the new bundle in the place of the folder that it is in.
pub fn runs_in_app_bundle(exe: &Path) -> bool {
    let folder = exe.parent().filter(|f| f.ends_with("Contents/MacOS"));
    let bundle = folder.and_then(|f| f.ancestors().nth(2));
    bundle.is_some_and(|b| b.extension().is_some_and(|e| e == "app"))
}

/// How long the front end has to save its input before an update is installed.
pub const FLUSH_WAIT: Duration = Duration::from_secs(5);

/// A version found by a check.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    /// The release notes, shown as plain text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// The "update" event for the front end.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum UpdateEvent {
    /// A new version to offer.
    Available(Offer),
    /// Downloading; total is unknown when the server does not say.
    Downloading {
        #[serde(flatten)]
        offer: Offer,
        done: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        total: Option<u64>,
    },
    /// Downloaded and checked; input is blocked while the app gets ready and the installer starts.
    Installing(Offer),
    /// A check the user asked for, or an update, failed; with an offer, it can be tried again.
    Failed {
        #[serde(flatten)]
        offer: Option<Offer>,
        message: String,
    },
    /// A check the user asked for found no newer version.
    None,
}

impl UpdateEvent {
    /// The version the event is about; None for the answers to a check the user asked for.
    pub fn offer(&self) -> Option<&Offer> {
        match self {
            Self::Available(offer) | Self::Installing(offer) => Some(offer),
            Self::Downloading { offer, .. } => Some(offer),
            Self::Failed { offer, .. } => offer.as_ref(),
            Self::None => None,
        }
    }
}

/// What a window that opens now is shown: the last event about a version, so an offer made before
/// the page listened is not lost. A version skipped since is not offered again.
pub fn shown_again(last: Option<&UpdateEvent>, s: &UpdateSettings) -> Option<UpdateEvent> {
    let event = last.filter(|e| e.offer().is_some())?;
    match event {
        UpdateEvent::Available(offer) if !should_offer(s, &offer.version, false) => None,
        _ => Some(event.clone()),
    }
}

/// What a check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    Found(Offer),
    Latest,
    Failed(String),
}

/// What the shell does with the version it holds for "Update now" after a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    Keep,
    /// The version just found replaces it.
    Replace,
    /// Nothing newer is offered any more: the version held and the last event about it go.
    Forget,
}

/// The answer to a check: what to show, and what becomes of the version held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub event: Option<UpdateEvent>,
    pub hold: Hold,
}

/// What to show after a check: an automatic check only offers a version that is not skipped and
/// says nothing else, so it never disturbs. held is the version an earlier check offered: a
/// check the user asked for that fails keeps offering it, and one that finds nothing newer
/// forgets it.
pub fn after_check(
    s: &UpdateSettings,
    checked: Checked,
    manual: bool,
    held: Option<&Offer>,
) -> Answer {
    let (event, hold) = match checked {
        Checked::Found(offer) if should_offer(s, &offer.version, manual) => {
            (Some(UpdateEvent::Available(offer)), Hold::Replace)
        }
        Checked::Found(_) => (None, Hold::Keep),
        Checked::Latest if manual => (Some(UpdateEvent::None), Hold::Forget),
        Checked::Latest => (None, Hold::Keep),
        Checked::Failed(error) => (
            manual.then(|| UpdateEvent::Failed {
                offer: held.cloned(),
                message: t!("update.check_failed", error = error),
            }),
            Hold::Keep,
        ),
    };
    Answer { event, hold }
}

/// How the front end answered the request to save its input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flushed {
    Saved,
    NotSaved,
    TimedOut,
}

/// The steps of an installation, which the shell does with the updater and the App.
pub trait InstallSteps {
    /// Downloads the installer and checks its signature; on_chunk gets each chunk's length and
    /// the total length when known.
    fn download(&mut self, on_chunk: &mut dyn FnMut(usize, Option<u64>))
    -> Result<Vec<u8>, String>;
    /// Asks the front end to save its input and waits at most FLUSH_WAIT.
    fn flush(&mut self) -> Flushed;
    /// App::prepare_update.
    fn prepare(&mut self) -> Result<(), String>;
    /// On Windows, starts the installer, which ends the program and starts it again: returns only
    /// when that failed. On Linux and macOS, replaces the app and returns.
    fn install(&mut self, bytes: &[u8]) -> Result<(), String>;
    /// Ends the program and starts the version just installed.
    fn restart(&mut self);
    /// App::resume_after_update_failure.
    fn resume(&mut self);
}

/// Runs an installation unless one is already under way, so a second press does nothing; true
/// when it ran. A step that panics ends like a failure: what prepare closed is opened again and
/// the offer is shown again, so the bar is not left downloading with its buttons disabled.
pub fn install_once(
    busy: &Busy,
    offer: &Offer,
    steps: &mut impl InstallSteps,
    emit: &dyn Fn(UpdateEvent),
) -> bool {
    let Some(_busy) = busy.start() else {
        return false;
    };
    let ran = std::panic::catch_unwind(AssertUnwindSafe(|| install(offer, steps, emit)));
    if ran.is_err() {
        // resume does nothing for what was not closed.
        let _ = std::panic::catch_unwind(AssertUnwindSafe(|| steps.resume()));
        emit(UpdateEvent::Failed {
            offer: Some(offer.clone()),
            message: t!("update.interrupted"),
        });
    }
    true
}

/// Downloads, has the front end save its input, gets the App ready, installs and restarts, in this
/// order. When a step fails the app goes on as before and the offer is shown again with the reason.
pub fn install(offer: &Offer, steps: &mut impl InstallSteps, emit: &dyn Fn(UpdateEvent)) {
    let fail = |message: String| {
        emit(UpdateEvent::Failed {
            offer: Some(offer.clone()),
            message,
        });
    };
    let mut progress = Progress::default();
    emit(progress.event(offer));
    let downloaded = steps.download(&mut |chunk, total| {
        if progress.add(chunk, total) {
            emit(progress.event(offer));
        }
    });
    let bytes = match downloaded {
        Ok(bytes) => bytes,
        Err(e) => return fail(t!("update.download_failed", error = e)),
    };
    emit(UpdateEvent::Installing(offer.clone()));
    match steps.flush() {
        Flushed::Saved => {}
        Flushed::NotSaved => return fail(t!("update.not_saved")),
        Flushed::TimedOut => return fail(t!("update.flush_timeout")),
    }
    if let Err(e) = steps.prepare() {
        return fail(t!("update.prepare_failed", error = e));
    }
    if let Err(e) = steps.install(&bytes) {
        steps.resume();
        return fail(t!("update.install_failed", error = e));
    }
    steps.restart();
}

/// Download progress; tells when it is worth showing, so the front end is not flooded with
/// events: at each new percent, or each MiB when the total is unknown.
#[derive(Default, Debug)]
struct Progress {
    done: u64,
    total: Option<u64>,
}

/// Without a total, progress is shown in steps of this many bytes.
const STEP_WITHOUT_TOTAL: u64 = 1 << 20;

impl Progress {
    /// Adds a chunk; true when the progress shown changes.
    fn add(&mut self, chunk: usize, total: Option<u64>) -> bool {
        let before = self.step();
        self.done = self.done.saturating_add(chunk as u64);
        self.total = total.filter(|&t| t > 0);
        self.step() != before
    }

    /// The step shown: a percent of the total, or else the MiB done.
    fn step(&self) -> (Option<u64>, u64) {
        match self.total {
            Some(total) => (
                Some(total),
                self.done.min(total).saturating_mul(100) / total,
            ),
            None => (None, self.done / STEP_WITHOUT_TOTAL),
        }
    }

    fn event(&self, offer: &Offer) -> UpdateEvent {
        UpdateEvent::Downloading {
            offer: offer.clone(),
            done: self.done,
            total: self.total,
        }
    }
}

/// Lets only one installation run at a time; the next can start once the guard is dropped.
#[derive(Default, Debug)]
pub struct Busy(AtomicBool);

/// Held while an installation runs.
#[must_use]
pub struct BusyGuard<'a>(&'a Busy);

impl Busy {
    /// None when one is already running.
    pub fn start(&self) -> Option<BusyGuard<'_>> {
        (!self.0.swap(true, Ordering::AcqRel)).then_some(BusyGuard(self))
    }

    pub fn running(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.0.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};

    const NOW: i64 = 1_800_000_000;

    fn checked(last_check: Option<i64>) -> UpdateSettings {
        UpdateSettings {
            last_check,
            ..UpdateSettings::default()
        }
    }

    #[test]
    fn checks_at_most_once_a_day() {
        assert!(should_check(&checked(None), NOW), "never checked");
        assert!(!should_check(&checked(Some(NOW)), NOW), "just checked");
        assert!(!should_check(&checked(Some(NOW - 86_399)), NOW));
        assert!(should_check(&checked(Some(NOW - 86_400)), NOW));
        assert!(should_check(&checked(Some(i64::MIN)), NOW), "no overflow");
    }

    #[test]
    fn a_last_check_in_the_future_does_not_hold_checks_back() {
        assert!(should_check(&checked(Some(NOW + 1)), NOW));
    }

    #[test]
    fn turned_off_never_checks() {
        let off = UpdateSettings {
            auto_check: false,
            ..UpdateSettings::default()
        };
        assert!(!should_check(&off, NOW));
        let off_ahead = UpdateSettings {
            last_check: Some(NOW + 1),
            ..off
        };
        assert!(!should_check(&off_ahead, NOW));
    }

    #[test]
    fn a_skipped_version_is_offered_only_when_asked() {
        let s = UpdateSettings {
            skipped: Some("1.1.0".into()),
            ..UpdateSettings::default()
        };
        assert!(!should_offer(&s, "1.1.0", false));
        assert!(should_offer(&s, "1.2.0", false));
        assert!(should_offer(&s, "1.1.0", true));
        assert!(should_offer(&s, "1.2.0", true));
        assert!(should_offer(&UpdateSettings::default(), "1.1.0", false));
    }

    #[test]
    fn defaults_check_automatically() {
        let s: UpdateSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(s, UpdateSettings::default());
        assert!(s.auto_check);
        assert_eq!((s.skipped, s.last_check), (None, None));
        let s: UpdateSettings = serde_json::from_str(r#"{"skipped": "1.1.0"}"#).unwrap();
        assert!(s.auto_check, "a missing field keeps its default");
    }

    fn offer() -> Offer {
        Offer {
            version: "1.1.0".into(),
            notes: Some("<b>Fixes</b>".into()),
        }
    }

    #[test]
    fn only_a_real_key_can_update() {
        assert!(!can_update(None));
        assert!(!can_update(Some("")));
        assert!(!can_update(Some("  ")));
        assert!(!can_update(Some(PLACEHOLDER_PUBKEY)));
        assert!(can_update(Some("dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWdu")));
    }

    #[test]
    fn only_the_running_appimage_is_replaced() {
        let (image, mounted) = ("/home/a/App.AppImage", "/tmp/.mount_AppX");
        let exe = Path::new("/tmp/.mount_AppX/usr/bin/buy-and-hold");
        let runs = |image: Option<&str>, mounted: Option<&str>| {
            runs_as_appimage(image.map(OsStr::new), mounted.map(Path::new), exe)
        };
        assert!(runs(Some(image), Some(mounted)));
        assert!(!runs(None, None), "the plain executable");
        assert!(!runs(None, Some(mounted)));
        assert!(!runs(Some(image), None));
        assert!(!runs(Some(""), Some(mounted)));
        assert!(!runs(Some(image), Some("")));
        // Started from a program that is an AppImage itself: the variables are that one's.
        assert!(!runs(Some(image), Some("/tmp/.mount_Other")));
    }

    #[test]
    fn on_macos_only_an_app_bundle_is_replaced() {
        for (exe, inside) in [
            (
                "/Applications/Buy and Hold.app/Contents/MacOS/buy-and-hold",
                true,
            ),
            ("/src/target/debug/buy-and-hold", false),
            ("/src/Contents/MacOS/buy-and-hold", false),
            ("/A.app/Contents/Resources/buy-and-hold", false),
            ("/A.app/Contents/MacOS/x/buy-and-hold", false),
            ("Contents/MacOS/buy-and-hold", false),
            ("", false),
        ] {
            assert_eq!(runs_in_app_bundle(Path::new(exe)), inside, "{exe}");
        }
    }

    #[test]
    fn events_have_the_shape_the_front_end_reads() {
        let json = |e: UpdateEvent| serde_json::to_value(e).unwrap();
        assert_eq!(
            json(UpdateEvent::Available(offer())),
            serde_json::json!({"state": "available", "version": "1.1.0", "notes": "<b>Fixes</b>"})
        );
        let bare = Offer {
            version: "1.1.0".into(),
            notes: None,
        };
        assert_eq!(
            json(UpdateEvent::Downloading {
                offer: bare.clone(),
                done: 5,
                total: None
            }),
            serde_json::json!({"state": "downloading", "version": "1.1.0", "done": 5})
        );
        assert_eq!(
            json(UpdateEvent::Downloading {
                offer: bare.clone(),
                done: 5,
                total: Some(10)
            }),
            serde_json::json!({"state": "downloading", "version": "1.1.0", "done": 5, "total": 10})
        );
        assert_eq!(
            json(UpdateEvent::Installing(bare.clone())),
            serde_json::json!({"state": "installing", "version": "1.1.0"})
        );
        assert_eq!(
            json(UpdateEvent::Failed {
                offer: Some(bare),
                message: "why".into()
            }),
            serde_json::json!({"state": "failed", "version": "1.1.0", "message": "why"})
        );
        assert_eq!(
            json(UpdateEvent::Failed {
                offer: None,
                message: "why".into()
            }),
            serde_json::json!({"state": "failed", "message": "why"})
        );
        assert_eq!(
            json(UpdateEvent::None),
            serde_json::json!({"state": "none"})
        );
    }

    fn answer(event: Option<UpdateEvent>, hold: Hold) -> Answer {
        Answer { event, hold }
    }

    #[test]
    fn an_automatic_check_shows_only_a_version_to_offer() {
        let skipped = UpdateSettings {
            skipped: Some("1.1.0".into()),
            ..UpdateSettings::default()
        };
        let found = || Checked::Found(offer());
        let failed = || Checked::Failed("offline".into());
        for held in [None, Some(&offer())] {
            assert_eq!(
                after_check(&UpdateSettings::default(), found(), false, held),
                answer(Some(UpdateEvent::Available(offer())), Hold::Replace)
            );
            let nothing = answer(None, Hold::Keep);
            assert_eq!(
                after_check(&skipped, found(), false, held),
                nothing,
                "skipped"
            );
            assert_eq!(after_check(&skipped, Checked::Latest, false, held), nothing);
            assert_eq!(
                after_check(&skipped, failed(), false, held),
                nothing,
                "never disturbs"
            );
        }
    }

    #[test]
    fn a_check_the_user_asked_for_says_what_it_found() {
        with_lang(Lang::En, || {
            let skipped = UpdateSettings {
                skipped: Some("1.1.0".into()),
                ..UpdateSettings::default()
            };
            assert_eq!(
                after_check(&skipped, Checked::Found(offer()), true, None),
                answer(Some(UpdateEvent::Available(offer())), Hold::Replace),
                "a skipped version too"
            );
            assert_eq!(
                after_check(&skipped, Checked::Latest, true, None),
                answer(Some(UpdateEvent::None), Hold::Forget)
            );
            assert_eq!(
                after_check(&skipped, Checked::Failed("offline".into()), true, None),
                answer(
                    Some(UpdateEvent::Failed {
                        offer: None,
                        message: "Could not check for updates: offline".into()
                    }),
                    Hold::Keep
                )
            );
        });
    }

    #[test]
    fn a_failed_check_keeps_the_version_held_and_nothing_newer_forgets_it() {
        with_lang(Lang::En, || {
            let s = UpdateSettings::default();
            let held = Some(&offer());
            assert_eq!(
                after_check(&s, Checked::Failed("offline".into()), true, held),
                answer(
                    Some(UpdateEvent::Failed {
                        offer: Some(offer()),
                        message: "Could not check for updates: offline".into()
                    }),
                    Hold::Keep
                ),
                "Update now stays"
            );
            assert_eq!(
                after_check(&s, Checked::Latest, true, held),
                answer(Some(UpdateEvent::None), Hold::Forget),
                "withdrawn: not offered again on a reload"
            );
        });
    }

    #[test]
    fn a_window_that_opens_later_is_shown_the_last_offer() {
        let s = UpdateSettings::default();
        let available = UpdateEvent::Available(offer());
        assert_eq!(shown_again(None, &s), None);
        assert_eq!(shown_again(Some(&available), &s), Some(available.clone()));
        let failed = UpdateEvent::Failed {
            offer: Some(offer()),
            message: "why".into(),
        };
        let others = [
            failed.clone(),
            UpdateEvent::Installing(offer()),
            UpdateEvent::Downloading {
                offer: offer(),
                done: 1,
                total: None,
            },
        ];
        for event in others {
            assert_eq!(shown_again(Some(&event), &s), Some(event.clone()));
        }
        let check_failed = UpdateEvent::Failed {
            offer: None,
            message: "offline".into(),
        };
        assert_eq!(shown_again(Some(&check_failed), &s), None, "said once");
        assert_eq!(shown_again(Some(&UpdateEvent::None), &s), None, "said once");
        let skipped = UpdateSettings {
            skipped: Some("1.1.0".into()),
            ..UpdateSettings::default()
        };
        assert_eq!(
            shown_again(Some(&available), &skipped),
            None,
            "skipped since"
        );
        assert_eq!(
            shown_again(Some(&failed), &skipped),
            Some(failed),
            "an update under way stays"
        );
    }

    /// An installation without a failure. The restart comes last: what it starts reads the data
    /// that prepare saved, from the file that install replaced.
    const ALL_STEPS: [&str; 5] = ["download", "flush", "prepare", "install", "restart"];

    /// Records the steps; each answers as set.
    #[derive(Default)]
    struct Fake {
        steps: Vec<&'static str>,
        chunks: Vec<(usize, Option<u64>)>,
        download: Option<String>,
        flush: Option<Flushed>,
        prepare: Option<String>,
        install: Option<String>,
        /// The step that panics.
        panic_at: Option<&'static str>,
        /// Whether the installation was marked busy, seen at the download.
        busy: Option<&'static Busy>,
        busy_seen: Vec<bool>,
    }

    impl Fake {
        fn step(&mut self, name: &'static str) {
            self.steps.push(name);
            assert_ne!(self.panic_at, Some(name), "a step that panics");
        }
    }

    impl InstallSteps for Fake {
        fn download(
            &mut self,
            on_chunk: &mut dyn FnMut(usize, Option<u64>),
        ) -> Result<Vec<u8>, String> {
            self.step("download");
            if let Some(busy) = self.busy {
                self.busy_seen.push(busy.running());
            }
            for &(chunk, total) in &self.chunks {
                on_chunk(chunk, total);
            }
            self.download.clone().map_or(Ok(vec![1, 2, 3]), Err)
        }
        fn flush(&mut self) -> Flushed {
            self.step("flush");
            self.flush.unwrap_or(Flushed::Saved)
        }
        fn prepare(&mut self) -> Result<(), String> {
            self.step("prepare");
            self.prepare.clone().map_or(Ok(()), Err)
        }
        fn install(&mut self, bytes: &[u8]) -> Result<(), String> {
            assert_eq!(bytes, [1, 2, 3], "what was downloaded");
            self.step("install");
            self.install.clone().map_or(Ok(()), Err)
        }
        fn restart(&mut self) {
            self.step("restart");
        }
        fn resume(&mut self) {
            self.steps.push("resume");
        }
    }

    /// Runs an installation in English; returns the steps taken and the events.
    fn run(fake: Fake) -> (Vec<&'static str>, Vec<UpdateEvent>) {
        let mut fake = fake;
        let events = std::cell::RefCell::new(Vec::new());
        with_lang(Lang::En, || {
            install(&offer(), &mut fake, &|e| events.borrow_mut().push(e));
        });
        (fake.steps, events.into_inner())
    }

    /// Runs install_once in English; returns whether it ran, the fake and the events.
    fn run_once(busy: &Busy, fake: Fake) -> (bool, Fake, Vec<UpdateEvent>) {
        let mut fake = fake;
        let events = std::cell::RefCell::new(Vec::new());
        let ran = with_lang(Lang::En, || {
            install_once(busy, &offer(), &mut fake, &|e| events.borrow_mut().push(e))
        });
        (ran, fake, events.into_inner())
    }

    #[test]
    fn an_installation_is_marked_busy_and_a_second_press_does_nothing() {
        static BUSY: Busy = Busy(AtomicBool::new(false));
        let (ran, fake, events) = run_once(
            &BUSY,
            Fake {
                busy: Some(&BUSY),
                ..Fake::default()
            },
        );
        assert!(ran);
        assert_eq!(fake.steps, ALL_STEPS);
        assert_eq!(fake.busy_seen, [true], "busy while it runs");
        assert_eq!(events.last(), Some(&UpdateEvent::Installing(offer())));
        assert!(!BUSY.running(), "free again afterwards");

        let first = BUSY.start();
        let (ran, fake, events) = run_once(&BUSY, Fake::default());
        assert!(!ran);
        assert!(fake.steps.is_empty(), "{:?}", fake.steps);
        assert!(events.is_empty(), "{events:?}");
        drop(first);
    }

    #[test]
    fn a_step_that_panics_shows_the_offer_again() {
        for step in ALL_STEPS {
            let busy = Busy::default();
            let (ran, fake, events) = run_once(
                &busy,
                Fake {
                    panic_at: Some(step),
                    ..Fake::default()
                },
            );
            assert!(ran, "{step}");
            assert_eq!(fake.steps.last(), Some(&"resume"), "{step}");
            assert_eq!(
                events.last(),
                Some(&failed(
                    "The update stopped unexpectedly and was not installed. Try again."
                )),
                "{step}"
            );
            assert!(!busy.running(), "{step}: it can be tried again");
        }
    }

    fn downloading(done: u64, total: Option<u64>) -> UpdateEvent {
        UpdateEvent::Downloading {
            offer: offer(),
            done,
            total,
        }
    }

    fn failed(message: &str) -> UpdateEvent {
        UpdateEvent::Failed {
            offer: Some(offer()),
            message: message.into(),
        }
    }

    #[test]
    fn an_installation_runs_its_steps_in_order() {
        let (steps, events) = run(Fake {
            chunks: vec![(50, Some(100)), (50, Some(100))],
            ..Fake::default()
        });
        assert_eq!(steps, ALL_STEPS);
        assert_eq!(
            events,
            [
                downloading(0, None),
                downloading(50, Some(100)),
                downloading(100, Some(100)),
                UpdateEvent::Installing(offer()),
            ]
        );
    }

    #[test]
    fn a_failed_download_installs_nothing() {
        let (steps, events) = run(Fake {
            download: Some("signature mismatch".into()),
            ..Fake::default()
        });
        assert_eq!(steps, ["download"]);
        assert_eq!(
            events.last(),
            Some(&failed("Could not download the update: signature mismatch"))
        );
        assert!(
            !events.contains(&UpdateEvent::Installing(offer())),
            "input stays free"
        );
    }

    #[test]
    fn input_that_is_not_saved_in_time_stops_the_installation() {
        for (flush, message) in [
            (Flushed::NotSaved, "Some input could not be saved"),
            (
                Flushed::TimedOut,
                "The window did not save its input in time",
            ),
        ] {
            let (steps, events) = run(Fake {
                flush: Some(flush),
                ..Fake::default()
            });
            assert_eq!(steps, ["download", "flush"], "{flush:?}");
            let Some(UpdateEvent::Failed {
                offer: Some(o),
                message: m,
            }) = events.last()
            else {
                panic!("{events:?}");
            };
            assert_eq!(o, &offer());
            assert!(m.starts_with(message), "{m}");
            assert!(
                m.ends_with("so the update was not installed. Try again."),
                "{m}"
            );
        }
    }

    #[test]
    fn an_app_that_cannot_get_ready_is_not_replaced() {
        let (steps, events) = run(Fake {
            prepare: Some("locked".into()),
            ..Fake::default()
        });
        assert_eq!(steps, ["download", "flush", "prepare"], "nothing to resume");
        assert_eq!(
            events.last(),
            Some(&failed(
                "Could not get ready for the update, so it was not installed: locked"
            ))
        );
    }

    #[test]
    fn an_installer_that_does_not_start_leaves_the_app_running() {
        let (steps, events) = run(Fake {
            install: Some("access denied".into()),
            ..Fake::default()
        });
        assert_eq!(steps, ["download", "flush", "prepare", "install", "resume"]);
        assert_eq!(
            events.last(),
            Some(&failed("Could not start the installer: access denied"))
        );
    }

    #[test]
    fn progress_is_shown_at_each_new_percent() {
        let mut p = Progress::default();
        assert!(p.add(0, Some(1_000)), "the total is known");
        assert!(!p.add(0, Some(1_000)));
        assert!(!p.add(9, Some(1_000)));
        assert!(p.add(1, Some(1_000)), "1%");
        assert_eq!((p.done, p.total), (10, Some(1_000)));
        assert!(!p.add(9, Some(1_000)));
        assert!(p.add(981, Some(1_000)), "100%");
        assert!(!p.add(5, Some(1_000)), "more than announced stays at 100%");
        assert_eq!(p.step(), (Some(1_000), 100));
    }

    #[test]
    fn progress_without_a_total_is_shown_each_mib() {
        let mib = 1usize << 20;
        let mut p = Progress::default();
        assert!(!p.add(mib - 1, None));
        assert!(p.add(1, None));
        assert!(!p.add(mib - 1, Some(0)), "a total of 0 is unknown");
        assert_eq!(p.total, None);
        assert!(p.add(1, None));
        assert_eq!(p.done, 2 << 20);
        assert!(p.add(0, Some(4 << 20)), "a total that arrives late");
        assert_eq!(p.step(), (Some(4 << 20), 50));
        let mut huge = Progress::default();
        assert!(huge.add(usize::MAX, Some(u64::MAX)), "no overflow");
        assert_eq!(
            huge.step().1,
            (usize::MAX as u64).saturating_mul(100) / u64::MAX
        );
    }

    #[test]
    fn only_one_installation_at_a_time() {
        let busy = Busy::default();
        assert!(!busy.running());
        let first = busy.start();
        assert!(first.is_some());
        assert!(busy.running());
        assert!(busy.start().is_none(), "the second press does nothing");
        drop(first);
        assert!(!busy.running());
        assert!(
            busy.start().is_some(),
            "after a failure it can be tried again"
        );
    }
}
