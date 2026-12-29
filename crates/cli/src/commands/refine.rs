use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, TryLockError};
use std::time::Duration;

use tokio::signal::unix::{SignalKind, signal};

use inspectah_refine::session::RefineSession;

#[derive(clap::Args)]
pub struct RefineArgs {
    /// Path to scan output tarball (.tar.gz)
    pub tarball: PathBuf,

    /// Port to bind (default: 8642, use 0 for ephemeral)
    #[arg(long, default_value = "8642")]
    pub port: u16,

    /// Open browser automatically (pass `--open false` to suppress)
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    pub open: bool,

    /// Start a fresh session, discarding any saved progress
    #[arg(long)]
    pub fresh: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionChoice {
    Resume,
    Fresh,
    Quit,
}

pub(crate) enum ResolveResult {
    Session(Box<RefineSession>),
    Quit,
}

pub(crate) fn resolve_session(
    tarball: &Path,
    fresh: bool,
    choice: Option<SessionChoice>,
    fresh_confirmed: bool,
) -> anyhow::Result<ResolveResult> {
    let session_path = inspectah_refine::autosave::session_file_path(tarball);

    if !fresh && session_path.exists() {
        let choice = choice.unwrap_or(SessionChoice::Quit);
        match choice {
            SessionChoice::Resume => match RefineSession::resume_from(tarball) {
                Ok(Some(s)) => {
                    let ops_count = s.view().stats.ops_applied;
                    eprintln!("Resumed session ({ops_count} ops active).");
                    Ok(ResolveResult::Session(Box::new(s)))
                }
                // A fresh session in its place would autosave over the
                // saved decisions: only `--fresh` discards them.
                Err(e) => anyhow::bail!(
                    "could not resume the saved session {}: {e}\n\
                     The saved session was kept. To discard it and start over, run \
                     again with --fresh --yes.",
                    session_path.display()
                ),
                Ok(None) => unreachable!("sidecar was just verified to exist"),
            },
            SessionChoice::Fresh => {
                let _ = std::fs::remove_file(&session_path);
                eprintln!("Discarded previous session.");
                let mut s = inspectah_refine::tarball::from_tarball(tarball)?;
                s.set_tarball_path(tarball.to_path_buf());
                Ok(ResolveResult::Session(Box::new(s)))
            }
            SessionChoice::Quit => Ok(ResolveResult::Quit),
        }
    } else if fresh && session_path.exists() {
        if !fresh_confirmed {
            return Ok(ResolveResult::Quit);
        }
        let _ = std::fs::remove_file(&session_path);
        eprintln!("Discarded previous session.");
        let mut s = inspectah_refine::tarball::from_tarball(tarball)?;
        s.set_tarball_path(tarball.to_path_buf());
        Ok(ResolveResult::Session(Box::new(s)))
    } else {
        let mut s = inspectah_refine::tarball::from_tarball(tarball)?;
        s.set_tarball_path(tarball.to_path_buf());
        Ok(ResolveResult::Session(Box::new(s)))
    }
}

/// One line answering a prompt. A closed input is an error, never a
/// default answer: automation that runs refine with no terminal must not
/// read success from a command that did nothing.
fn read_answer(input: &mut impl BufRead) -> anyhow::Result<String> {
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        eprintln!();
        anyhow::bail!(
            "no answer: standard input is closed. Run again with --yes to resume the saved \
             session, or with --fresh --yes to discard it."
        );
    }
    Ok(answer)
}

/// When the session was saved, for the prompt: the sidecar writes Unix
/// seconds with an `s` suffix, shown as an RFC 3339 UTC time. Anything
/// else is shown as written.
fn saved_at_display(saved_at: &str) -> String {
    saved_at
        .strip_suffix('s')
        .and_then(|secs| secs.parse::<i64>().ok())
        .and_then(|secs| time::OffsetDateTime::from_unix_timestamp(secs).ok())
        .and_then(|at| {
            at.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_else(|| saved_at.to_owned())
}

fn read_session_choice(
    tarball: &Path,
    assume_yes: bool,
    input: &mut impl BufRead,
) -> anyhow::Result<SessionChoice> {
    use std::io::Write;

    match inspectah_refine::autosave::load_session(tarball) {
        Ok(Some(state)) => {
            eprintln!("Found saved session:");
            eprintln!(
                "  Operations: {} ({} active, {} redo)",
                state.timeline.len(),
                state.cursor,
                state.timeline.len() - state.cursor
            );
            eprintln!("  Saved at: {}", saved_at_display(&state.saved_at));
            eprintln!();

            // `--yes` keeps the operator's saved decisions; discarding
            // them takes `--fresh` as well.
            if assume_yes {
                eprintln!("Resuming the saved session (--yes).");
                return Ok(SessionChoice::Resume);
            }
            eprint!("[r] Resume  [f] Start fresh  [q] Quit: ");
            std::io::stderr().flush()?;
            let answer = read_answer(input)?;
            match answer.trim().to_lowercase().as_str() {
                "r" | "resume" => Ok(SessionChoice::Resume),
                "f" | "fresh" => Ok(SessionChoice::Fresh),
                _ => Ok(SessionChoice::Quit),
            }
        }
        Ok(None) => Ok(SessionChoice::Fresh),
        // Never discard saved decisions the operator has not seen: keep the
        // file and say how to drop it.
        Err(e) => anyhow::bail!(
            "could not load the saved session {}: {e}\n\
             The saved session was kept. To discard it and start over, run \
             again with --fresh.",
            inspectah_refine::autosave::session_file_path(tarball).display()
        ),
    }
}

fn read_fresh_confirm(
    tarball: &Path,
    assume_yes: bool,
    input: &mut impl BufRead,
) -> anyhow::Result<bool> {
    use std::io::Write;

    match inspectah_refine::autosave::load_session(tarball) {
        Ok(Some(state)) => {
            if assume_yes {
                return Ok(true);
            }
            eprint!("Discard {} saved operations? [y/N]: ", state.timeline.len());
            std::io::stderr().flush()?;
            let answer = read_answer(input)?;
            Ok(answer.trim().to_lowercase() == "y")
        }
        _ => Ok(true),
    }
}

/// Ask the operator about any saved session, reading answers from `input`,
/// and resolve the session to serve. `assume_yes` answers every prompt:
/// it resumes a saved session, and with `fresh` confirms the discard.
pub(crate) fn open_session(
    tarball: &Path,
    fresh: bool,
    assume_yes: bool,
    input: &mut impl BufRead,
) -> anyhow::Result<ResolveResult> {
    let session_path = inspectah_refine::autosave::session_file_path(tarball);

    let choice = if !fresh && session_path.exists() {
        Some(read_session_choice(tarball, assume_yes, input)?)
    } else {
        None
    };

    let fresh_confirmed = if fresh && session_path.exists() {
        read_fresh_confirm(tarball, assume_yes, input)?
    } else {
        false
    };

    resolve_session(tarball, fresh, choice, fresh_confirmed)
}

pub fn run_refine(args: &RefineArgs, assume_yes: bool) -> anyhow::Result<()> {
    eprintln!("Loading snapshot...");

    let mut session = match open_session(
        &args.tarball,
        args.fresh,
        assume_yes,
        &mut std::io::stdin().lock(),
    )? {
        ResolveResult::Session(s) => *s,
        ResolveResult::Quit => {
            eprintln!("Quit.");
            return Ok(());
        }
    };
    eprintln!("{}", launch_check(&mut session, &args.tarball));

    let state = Arc::new(inspectah_web::handlers::AppState {
        session: Arc::new(Mutex::new(session)),
    });

    // Handlers do blocking work on the server runtime's workers. One that
    // blocks the worker polling for I/O leaves that runtime blind to
    // signals, so the Ctrl-C wait and the shutdown timers run on their own
    // runtime, on this thread.
    let server_rt = tokio::runtime::Runtime::new()?;
    let control_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let served = control_rt.block_on(async {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], args.port));
        // A listener belongs to the runtime it is bound on.
        let listener = server_rt
            .spawn(tokio::net::TcpListener::bind(addr))
            .await??;
        let actual_addr = listener.local_addr()?;
        let origin = format!("http://{actual_addr}");

        eprintln!("Starting refine server on {origin}");
        eprintln!("Press Ctrl-C to stop.");

        if args.open {
            let url = origin.clone();
            // On the server runtime, whose teardown is bounded.
            server_rt.spawn_blocking(move || {
                let _ = open::that(&url);
            });
        }

        let app = inspectah_web::router(state.clone(), &origin);

        serve_until_ctrl_c(server_rt.handle(), listener, app).await?;

        // Before teardown, so a second Ctrl-C after this line is known to
        // land in teardown.
        if let Some(line) = exit_line(&exit_check(&state.session).await, &args.tarball) {
            eprintln!("{line}");
        }
        Ok::<(), anyhow::Error>(())
    });
    // Dropping the runtime waits for every blocking task without limit,
    // so an export cut short could still pin the process here. The control
    // runtime has no tasks of its own, so dropping it does not wait.
    server_rt.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
    served
}

/// How long the first Ctrl-C waits for in-flight requests before exiting.
const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
/// How long shutdown waits for the session lock to check for unsaved
/// changes. A handler that outlived the drain may hold it for good.
const POST_SERVE_LOCK_WAIT: Duration = Duration::from_secs(1);
/// How often shutdown retries the session lock within that wait.
const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(20);
/// How long server runtime teardown may wait for blocking tasks after the drain.
const RUNTIME_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
/// Exit code for the second Ctrl-C: 128 + SIGINT, as a shell reports it.
const FORCE_QUIT_EXIT_CODE: i32 = 130;

/// Serve until Ctrl-C, keeping the banner's "Press Ctrl-C to stop" true.
///
/// The first Ctrl-C starts a graceful shutdown bounded by
/// [`SHUTDOWN_DRAIN_TIMEOUT`]: hyper counts any connection holding a
/// partial request as busy, and `axum::serve` gives hyper no timer, so its
/// header read timeout never fires and an unbounded drain can hang
/// forever. Every Ctrl-C after the first exits at once with 130, through
/// [`arm_force_quit`], for the rest of the process's life.
///
/// The server runs on `server_rt`. The caller must run this future on a
/// different runtime, so a handler that blocks a server worker cannot stop
/// the signal or the drain timer from being seen.
async fn serve_until_ctrl_c(
    server_rt: &tokio::runtime::Handle,
    listener: tokio::net::TcpListener,
    app: axum::Router,
) -> anyhow::Result<()> {
    // The tokio listener first, so every SIGINT from here on starts the
    // drain, even one that lands while the force quit is being armed.
    let mut sigint = signal(SignalKind::interrupt())?;
    arm_force_quit()?;
    let (start_drain, drain_started) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(listener, app).with_graceful_shutdown(async move {
        let _ = drain_started.await;
    });
    let mut server = server_rt.spawn(server.into_future());

    tokio::select! {
        result = &mut server => return Ok(server_result(result)?),
        _ = sigint.recv() => {}
    }
    eprintln!("\nShutting down (press Ctrl-C again to force quit)...");
    let _ = start_drain.send(());

    tokio::select! {
        result = &mut server => server_result(result)?,
        () = tokio::time::sleep(SHUTDOWN_DRAIN_TIMEOUT) => {
            // Dropping the handle would leave the task running, able to
            // accept a request after the exit check. Connections already
            // accepted have their own tasks and are left alone.
            server.abort();
            eprintln!(
                "Connections still open after {}s; exiting anyway.",
                SHUTDOWN_DRAIN_TIMEOUT.as_secs()
            );
        }
    }
    Ok(())
}

/// How the server task ended. A panic in it carries on in the caller, as if
/// the server had run there.
fn server_result(
    joined: Result<std::io::Result<()>, tokio::task::JoinError>,
) -> std::io::Result<()> {
    match joined.map_err(tokio::task::JoinError::try_into_panic) {
        Ok(result) => result,
        Err(Ok(panic)) => std::panic::resume_unwind(panic),
        Err(Err(cancelled)) => Err(cancelled.into()),
    }
}

/// Make every SIGINT after the first exit the process with
/// [`FORCE_QUIT_EXIT_CODE`], from inside the signal handler.
///
/// A tokio signal stream only helps while something polls it, so it cannot
/// cover the session-lock wait or runtime teardown, where a stalled
/// handler can pin the process. The handler runs regardless of the
/// runtime. The first SIGINT arms it from inside the handler, so arming
/// does not wait for the async side to consume that signal, and the tokio
/// stream still sees the first to start the drain. Order matters: the conditional exit is
/// registered before the flag that arms it, so the first SIGINT checks the
/// flag before setting it. Installed only once serving starts, so the
/// resume prompt keeps SIGINT's default action.
///
/// The caller creates the tokio listener first, so a SIGINT that lands
/// between these two registrations, or just before them, still starts the
/// drain but does not arm: force quit then takes one more Ctrl-C than
/// usual. The window is two back-to-back system calls, so it is accepted
/// rather than closed with a single hand-written handler.
fn arm_force_quit() -> std::io::Result<()> {
    use signal_hook::consts::SIGINT;

    let armed = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register_conditional_shutdown(
        SIGINT,
        FORCE_QUIT_EXIT_CODE,
        Arc::clone(&armed),
    )?;
    signal_hook::flag::register(SIGINT, armed)?;
    Ok(())
}

/// The launch check (autosave spec § 2.2): whether refine can write the
/// session file, said before the server starts, so an operator on a
/// read-only copy hears it before making a decision.
///
/// A resumed session has already made its resume write, and its save state
/// records how that went: a probe could pass where the real write failed,
/// so it is reported as it is. A fresh session has made no write (`None`)
/// and is probed: a failing probe records the failure, a passing one
/// records nothing. Returns the line to print: the start line, or the
/// fresh or resumed warning. Never reads input.
pub(crate) fn launch_check(session: &mut RefineSession, tarball: &Path) -> String {
    use inspectah_refine::autosave::{AutosaveState, probe_writable, session_file_path};

    // Only a resume writes before the server starts.
    let resumed = *session.autosave_state() != AutosaveState::None;
    if !resumed && let Err(e) = probe_writable(tarball) {
        session.record_probe_failure(&e);
    }
    match session.autosave_state() {
        AutosaveState::None | AutosaveState::Saved => format!(
            "Session saved to {} after each change.",
            session_file_path(tarball).display()
        ),
        AutosaveState::Failed { path, error, .. } if resumed => format!(
            "Warning: refine cannot write the session file {path}: {error}.\n\
             The session you resumed is still in that file, but until refine can write\n\
             it, new changes are lost when refine stops. To keep them, export before you\n\
             stop refine, then run refine on the exported tarball in a directory you can\n\
             write to."
        ),
        AutosaveState::Failed { path, error, .. } => format!(
            "Warning: refine cannot write the session file {path}: {error}.\n\
             Your changes will apply and Export will work, but until refine can write\n\
             this file, your changes are lost when refine stops. To keep your work, stop\n\
             refine now (Ctrl-C) and run it on a copy of the tarball in a directory you\n\
             can write to."
        ),
    }
}

/// What shutdown could learn about the session file (autosave spec § 2.7).
#[derive(Debug, PartialEq, Eq)]
enum ExitCheck {
    /// A change is missing from the session file: its write failed or was
    /// skipped. Outranks the decisions matching the defaults, since the
    /// file then still holds older decisions the next run would resume.
    Unsaved { path: String, error: String },
    /// Every change is saved, and the decisions differ from the defaults.
    Saved,
    /// Every change is saved, and the decisions are the defaults.
    Clean,
    /// A request still held the session after [`POST_SERVE_LOCK_WAIT`].
    Unknown,
}

/// What the session says about its file, read under one guard.
fn session_exit_check(session: &RefineSession) -> ExitCheck {
    use inspectah_refine::autosave::AutosaveState;

    match session.autosave_state() {
        // The flag is set only together with a failure, which stays
        // recorded until a write succeeds and clears both.
        AutosaveState::Failed { path, error, .. } if session.has_unsaved_change() => {
            ExitCheck::Unsaved {
                path: path.clone(),
                error: error.clone(),
            }
        }
        _ if session.is_dirty() => ExitCheck::Saved,
        _ => ExitCheck::Clean,
    }
}

/// Check the session file's state at shutdown, waiting at most
/// [`POST_SERVE_LOCK_WAIT`] for the session lock.
///
/// A handler cut off by the drain timeout keeps running and may hold the
/// lock through a stalled autosave, so an unbounded `lock()` here could
/// hang shutdown. Giving up costs only the stop line: autosave already ran
/// for every completed mutation, and the in-flight one either finishes or
/// is lost with the process either way. A poisoned lock is read anyway,
/// since a panicked handler should not turn a clean stop into a panic.
async fn exit_check(session: &Mutex<RefineSession>) -> ExitCheck {
    let deadline = tokio::time::Instant::now() + POST_SERVE_LOCK_WAIT;
    loop {
        match session.try_lock() {
            Ok(guard) => return session_exit_check(&guard),
            Err(TryLockError::Poisoned(poisoned)) => {
                return session_exit_check(&poisoned.into_inner());
            }
            Err(TryLockError::WouldBlock) if tokio::time::Instant::now() >= deadline => {
                return ExitCheck::Unknown;
            }
            Err(TryLockError::WouldBlock) => tokio::time::sleep(LOCK_RETRY_INTERVAL).await,
        }
    }
}

/// The line shutdown prints for `check`, if any. None mentions export:
/// refine does not record whether the operator exported.
fn exit_line(check: &ExitCheck, tarball: &Path) -> Option<String> {
    match check {
        ExitCheck::Unsaved { path, error } => Some(format!(
            "Warning: your latest changes were not saved to {path} ({error}). Running refine \
             on this tarball again starts from the last session that was saved, if any."
        )),
        ExitCheck::Saved => Some(format!(
            "Your changes are saved in {}. Run inspectah refine {} again to resume them.",
            inspectah_refine::autosave::session_file_path(tarball).display(),
            tarball.display()
        )),
        ExitCheck::Clean => None,
        ExitCheck::Unknown => Some(format!(
            "Warning: a request still held the session after {}s, so the save state \
             could not be checked.",
            POST_SERVE_LOCK_WAIT.as_secs()
        )),
    }
}

#[cfg(test)]
mod tests {
    /// A carried unit from the vendor directory, owned as given.
    fn test_carried_unit(
        name: inspectah_core::types::units::UnitName,
        owning_package: Option<String>,
    ) -> inspectah_core::types::units::CarriedUnit {
        use inspectah_core::types::units::{CarriedUnit, UnitFragment, UnitSubject};
        let fragment = UnitFragment::Vendor {
            file: name.clone(),
            owning_package,
        };
        CarriedUnit::try_from(UnitSubject::new(name, fragment).expect("file is the unit"))
            .expect("a test unit is carried")
    }

    use super::*;
    use inspectah_core::snapshot::InspectionSnapshot;
    use inspectah_core::types::redaction::RedactionState;

    fn redacted_snapshot() -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.redaction_state = Some(RedactionState::FullyRedacted {
            redacted_by: "test".into(),
            config_hash: "test".into(),
        });
        snap
    }

    fn write_test_tarball(path: &Path) {
        write_snapshot_tarball(path, &redacted_snapshot());
    }

    fn write_snapshot_tarball(path: &Path, snap: &InspectionSnapshot) {
        let json = serde_json::to_string(&crate::own_base::with_own_base(snap.clone())).unwrap();
        let file = std::fs::File::create(path).unwrap();
        let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut tar = tar::Builder::new(gz);
        let data = json.as_bytes();
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, "host/inspection-snapshot.json", data)
            .unwrap();
        tar.finish().unwrap();
    }

    fn setup_with_session() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let tarball = dir.path().join("test.tar.gz");
        write_test_tarball(&tarball);
        let mut session = inspectah_refine::tarball::from_tarball(&tarball).unwrap();
        session.set_tarball_path(tarball.clone());
        // Force a session file by saving directly
        let state = inspectah_refine::autosave::SessionState {
            schema_version: 3,
            tarball_path: tarball.clone(),
            tarball_hash: inspectah_refine::autosave::compute_tarball_hash(&tarball).unwrap(),
            timeline: vec![],
            cursor: 0,
            saved_at: "2026-05-21T00:00:00Z".into(),
        };
        inspectah_refine::autosave::save_session(&state, &tarball).unwrap();
        (dir, tarball)
    }

    #[test]
    fn resolve_no_session_loads_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let tarball = dir.path().join("test.tar.gz");
        write_test_tarball(&tarball);

        let result = resolve_session(&tarball, false, None, false).unwrap();
        assert!(matches!(result, ResolveResult::Session(_)));
    }

    #[test]
    fn resolve_with_session_resume_loads_session() {
        let (_dir, tarball) = setup_with_session();

        let result = resolve_session(&tarball, false, Some(SessionChoice::Resume), false).unwrap();
        assert!(matches!(result, ResolveResult::Session(_)));
    }

    #[test]
    fn resolve_with_session_fresh_discards_and_loads() {
        let (_dir, tarball) = setup_with_session();
        let session_path = inspectah_refine::autosave::session_file_path(&tarball);
        assert!(session_path.exists(), "sidecar must exist before test");

        let result = resolve_session(&tarball, false, Some(SessionChoice::Fresh), false).unwrap();
        assert!(matches!(result, ResolveResult::Session(_)));
        assert!(
            !session_path.exists(),
            "sidecar must be deleted after fresh"
        );
    }

    #[test]
    fn resolve_with_session_quit_returns_quit() {
        let (_dir, tarball) = setup_with_session();

        let result = resolve_session(&tarball, false, Some(SessionChoice::Quit), false).unwrap();
        assert!(matches!(result, ResolveResult::Quit));
    }

    #[test]
    fn resolve_fresh_flag_confirmed_discards() {
        let (_dir, tarball) = setup_with_session();
        let session_path = inspectah_refine::autosave::session_file_path(&tarball);

        let result = resolve_session(&tarball, true, None, true).unwrap();
        assert!(matches!(result, ResolveResult::Session(_)));
        assert!(!session_path.exists(), "sidecar must be deleted");
    }

    #[test]
    fn resolve_fresh_flag_not_confirmed_quits() {
        let (_dir, tarball) = setup_with_session();
        let session_path = inspectah_refine::autosave::session_file_path(&tarball);

        let result = resolve_session(&tarball, true, None, false).unwrap();
        assert!(matches!(result, ResolveResult::Quit));
        assert!(
            session_path.exists(),
            "sidecar must survive when not confirmed"
        );
    }

    const STATE_ROW_UNIT: &str = "httpd.service";

    /// A tarball whose snapshot has one unit state row, `httpd.service`.
    fn write_units_tarball(path: &Path) {
        use inspectah_core::types::units::{
            PresetDefault, UnitName, UnitSection, UnitState, UnitStateChange,
        };

        let mut snap = redacted_snapshot();
        snap.units = Some(UnitSection {
            state_changes: vec![
                UnitStateChange::new(
                    test_carried_unit(
                        UnitName::try_from(STATE_ROW_UNIT.to_string()).unwrap(),
                        None,
                    ),
                    UnitState::Enabled,
                    Some(PresetDefault::Disable),
                )
                .unwrap(),
            ],
            ..Default::default()
        });
        write_snapshot_tarball(path, &snap);
    }

    /// Write a sidecar for `tarball` holding one exclude of
    /// `STATE_ROW_UNIT`, with its item id spelled with `kind`, so the
    /// operation kind retired with the units rename can be written.
    fn write_sidecar_excluding_unit(tarball: &Path, kind: &str) -> Vec<u8> {
        use inspectah_core::types::units::UnitName;
        use inspectah_refine::types::{ItemId, RefinementOp, TimelineEntry};

        let state = inspectah_refine::autosave::SessionState {
            schema_version: 3,
            tarball_path: tarball.to_path_buf(),
            tarball_hash: inspectah_refine::autosave::compute_tarball_hash(tarball).unwrap(),
            timeline: vec![TimelineEntry::Op(RefinementOp::SetInclude {
                item_id: ItemId::Unit {
                    unit: UnitName::try_from(STATE_ROW_UNIT.to_string()).unwrap(),
                },
                include: false,
                acknowledged: false,
            })],
            cursor: 1,
            saved_at: "2026-11-13T00:00:00Z".into(),
        };
        let json = serde_json::to_string(&state)
            .unwrap()
            .replace(r#""kind":"Unit""#, &format!(r#""kind":"{kind}""#));
        assert!(
            json.contains(&format!(r#""kind":"{kind}""#)),
            "the sidecar must hold the `{kind}` kind it was asked to write: {json}"
        );
        let session_path = inspectah_refine::autosave::session_file_path(tarball);
        std::fs::write(&session_path, &json).unwrap();
        json.into_bytes()
    }

    /// A sidecar saved before the units rename holds a `Service` operation,
    /// which no longer loads. The command stops with the load error and
    /// keeps the sidecar untouched instead of discarding it as if the
    /// operator had chosen to start fresh. The same sidecar with the
    /// `Unit` kind is the positive control: it resumes and applies.
    #[test]
    fn open_unloadable_session_stops_and_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let tarball = dir.path().join("test.tar.gz");
        write_units_tarball(&tarball);
        let session_path = inspectah_refine::autosave::session_file_path(&tarball);

        let saved = write_sidecar_excluding_unit(&tarball, "Service");
        // An answer is offered so a prompt, had one been shown, could not
        // block or quit; the refusal must come before any prompt.
        let err = match open_session(&tarball, false, false, &mut std::io::Cursor::new("f\n")) {
            Err(e) => format!("{e:#}"),
            Ok(_) => panic!("a sidecar that cannot be loaded must stop the command"),
        };
        assert!(
            err.contains("`Service`"),
            "the error must carry the load error naming the refused kind: {err}"
        );
        assert!(
            err.contains(&session_path.display().to_string()),
            "the error must say where the kept session is: {err}"
        );
        assert!(
            err.contains("kept") && err.contains("--fresh"),
            "the error must say the session was kept and how to discard it: {err}"
        );
        assert_eq!(
            std::fs::read(&session_path).expect("the sidecar must still exist"),
            saved,
            "the sidecar must be byte-for-byte intact"
        );

        // Positive control: the same operation under the `Unit` kind resumes.
        write_sidecar_excluding_unit(&tarball, "Unit");
        let session = match open_session(&tarball, false, false, &mut std::io::Cursor::new("r\n")) {
            Ok(ResolveResult::Session(s)) => s,
            Ok(ResolveResult::Quit) => panic!("answering resume must not quit"),
            Err(e) => panic!("a saved `Unit` operation must resume: {e:#}"),
        };
        assert_eq!(session.view().stats.ops_applied, 1);
        let units = session.snapshot_projected().units.unwrap();
        let row = units
            .state_changes
            .iter()
            .find(|s| s.unit().name().as_str() == STATE_ROW_UNIT)
            .expect("the state row is present");
        assert!(
            !row.disposition.is_included(),
            "the resumed exclude must apply to {STATE_ROW_UNIT}"
        );
    }

    /// `--yes` answers the saved-session prompt without reading input: it
    /// resumes, and with `--fresh` discards. With no `--yes`, a closed
    /// input is an error naming `--yes`, not a quit that exits 0; a typed
    /// `q` still quits.
    #[test]
    fn yes_answers_the_saved_session_prompt_and_closed_input_fails() {
        let dir = tempfile::tempdir().unwrap();
        let tarball = dir.path().join("test.tar.gz");
        write_units_tarball(&tarball);
        let session_path = inspectah_refine::autosave::session_file_path(&tarball);
        write_sidecar_excluding_unit(&tarball, "Unit");
        let closed = || std::io::Cursor::new("");

        match open_session(&tarball, false, true, &mut closed()) {
            Ok(ResolveResult::Session(s)) => assert_eq!(s.view().stats.ops_applied, 1),
            Ok(ResolveResult::Quit) => panic!("--yes must resume, not quit"),
            Err(e) => panic!("--yes must resume: {e:#}"),
        }
        assert!(session_path.exists(), "resuming keeps the sidecar");

        for fresh in [false, true] {
            let err = match open_session(&tarball, fresh, false, &mut closed()) {
                Err(e) => format!("{e:#}"),
                Ok(_) => panic!("fresh={fresh}: a closed input must fail"),
            };
            assert!(err.contains("--yes"), "fresh={fresh}: {err}");
            assert!(session_path.exists(), "fresh={fresh}: the sidecar is kept");
        }
        assert!(matches!(
            open_session(&tarball, false, false, &mut std::io::Cursor::new("q\n")),
            Ok(ResolveResult::Quit)
        ));

        let result = open_session(&tarball, true, true, &mut closed()).unwrap();
        assert!(matches!(result, ResolveResult::Session(_)));
        assert!(!session_path.exists(), "--fresh --yes discards the sidecar");
    }

    /// A saved session whose tarball changed since it was saved loads but
    /// cannot resume. Whether `--yes` resumed it or the operator answered
    /// resume, the command stops with the cause and the way to discard
    /// it, the sidecar untouched, and no fresh session is served in its
    /// place: only `--fresh` discards saved decisions.
    #[test]
    fn a_failed_resume_stops_and_keeps_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let tarball = dir.path().join("test.tar.gz");
        write_units_tarball(&tarball);
        let session_path = inspectah_refine::autosave::session_file_path(&tarball);
        let saved = write_sidecar_excluding_unit(&tarball, "Unit");
        // Another valid scan at the same path.
        write_test_tarball(&tarball);

        for (assume_yes, answer) in [(true, ""), (false, "r\n")] {
            let ctx = format!("--yes={assume_yes}, answer {answer:?}");
            let err = match open_session(
                &tarball,
                false,
                assume_yes,
                &mut std::io::Cursor::new(answer),
            ) {
                Err(e) => format!("{e:#}"),
                Ok(ResolveResult::Session(_)) => panic!("{ctx}: a fresh session was served"),
                Ok(ResolveResult::Quit) => panic!("{ctx}: a failed resume must be an error"),
            };
            assert!(err.contains("stale tarball"), "{ctx}: the cause: {err}");
            assert!(
                err.contains(&session_path.display().to_string()),
                "{ctx}: where the kept session is: {err}"
            );
            assert!(
                err.contains("kept") && err.contains("--fresh --yes"),
                "{ctx}: the session was kept and how to discard it: {err}"
            );
            assert_eq!(
                std::fs::read(&session_path).expect("the sidecar must still exist"),
                saved,
                "{ctx}: the sidecar must be byte-for-byte intact"
            );
        }

        let result = open_session(&tarball, true, true, &mut std::io::Cursor::new("")).unwrap();
        assert!(matches!(result, ResolveResult::Session(_)));
        assert!(!session_path.exists(), "--fresh --yes discards the sidecar");
    }

    #[test]
    fn saved_at_shows_unix_seconds_as_a_utc_time() {
        for (saved_at, shown) in [
            ("1795153386s", "2026-11-20T05:43:06Z"),
            ("2026-05-21T00:00:00Z", "2026-05-21T00:00:00Z"),
            ("soon", "soon"),
        ] {
            assert_eq!(saved_at_display(saved_at), shown, "{saved_at}");
        }
    }

    /// `--fresh` still discards a sidecar that cannot be loaded.
    #[test]
    fn open_fresh_flag_discards_unloadable_session() {
        let dir = tempfile::tempdir().unwrap();
        let tarball = dir.path().join("test.tar.gz");
        write_units_tarball(&tarball);
        let session_path = inspectah_refine::autosave::session_file_path(&tarball);
        write_sidecar_excluding_unit(&tarball, "Service");

        let result = open_session(&tarball, true, false, &mut std::io::Cursor::new("")).unwrap();
        assert!(matches!(result, ResolveResult::Session(_)));
        assert!(!session_path.exists(), "--fresh must discard the sidecar");
    }

    // --- Launch check and stop lines (autosave spec § 2.2, § 2.7) ---

    use inspectah_refine::autosave::AutosaveState;
    use std::os::unix::fs::PermissionsExt;

    /// Makes `dir` read-only until dropped. `None` when the process writes
    /// into a 0555 directory anyway (root's access), where the case cannot
    /// be tested.
    struct ReadOnly(PathBuf);

    impl ReadOnly {
        fn new(dir: &Path) -> Option<Self> {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            let guard = Self(dir.to_path_buf());
            if std::fs::create_dir(dir.join("root-check")).is_ok() {
                eprintln!("skipped: running with root's access, a 0555 directory is writable");
                return None;
            }
            Some(guard)
        }
    }

    impl Drop for ReadOnly {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
    }

    const CONFIG_ROW: &str = "/etc/httpd/conf/httpd.conf";

    /// Excludes `CONFIG_ROW`: a change `is_dirty` counts.
    fn exclude_config() -> inspectah_refine::types::RefinementOp {
        use inspectah_refine::types::{ItemId, RefinementOp};
        RefinementOp::SetInclude {
            item_id: ItemId::Config {
                path: CONFIG_ROW.into(),
            },
            include: false,
            acknowledged: false,
        }
    }

    /// A fresh autosaving session over a tarball with one included config
    /// row, in a new directory.
    fn fresh_config_session() -> (tempfile::TempDir, PathBuf, RefineSession) {
        use inspectah_core::types::Disposition;
        use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};

        let dir = tempfile::tempdir().unwrap();
        let tarball = dir.path().join("test.tar.gz");
        let mut snap = redacted_snapshot();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: CONFIG_ROW.into(),
                kind: ConfigFileKind::RpmOwnedModified,
                disposition: Disposition::included(),
                ..Default::default()
            }],
        });
        write_snapshot_tarball(&tarball, &snap);
        let mut session = inspectah_refine::tarball::from_tarball(&tarball).unwrap();
        session.set_tarball_path(tarball.clone());
        (dir, tarball, session)
    }

    const FRESH_WARNING: &str = "To keep your work, stop\nrefine now (Ctrl-C)";
    const RESUMED_WARNING: &str = "The session you resumed is still in that file";

    #[test]
    fn launch_check_on_a_writable_fresh_session_prints_the_start_line() {
        let (_dir, tarball, mut session) = fresh_config_session();
        let line = launch_check(&mut session, &tarball);
        let sidecar = inspectah_refine::autosave::session_file_path(&tarball);
        assert_eq!(
            line,
            format!("Session saved to {} after each change.", sidecar.display())
        );
        assert_eq!(*session.autosave_state(), AutosaveState::None);
        assert!(!sidecar.exists(), "the probe never writes the session file");
    }

    #[test]
    fn launch_check_on_a_read_only_fresh_session_warns_and_records_it() {
        let (dir, tarball, mut session) = fresh_config_session();
        let Some(_ro) = ReadOnly::new(dir.path()) else {
            return;
        };
        let line = launch_check(&mut session, &tarball);
        let sidecar = inspectah_refine::autosave::session_file_path(&tarball);
        assert!(
            line.starts_with(&format!(
                "Warning: refine cannot write the session file {}: ",
                sidecar.display()
            )),
            "{line}"
        );
        assert!(line.contains(FRESH_WARNING), "{line}");
        assert!(!line.contains("Session saved to"), "{line}");
        assert!(
            matches!(
                session.autosave_state(),
                AutosaveState::Failed {
                    retrying: false,
                    ..
                }
            ),
            "{:?}",
            session.autosave_state()
        );
    }

    /// A resume whose write failed is reported as it is, even once the
    /// directory is writable: a passing probe never clears a recorded
    /// failure, so no probe runs.
    #[test]
    fn launch_check_reports_a_failed_resume_write_and_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let tarball = dir.path().join("test.tar.gz");
        write_units_tarball(&tarball);
        let older = write_sidecar_excluding_unit(&tarball, "Unit");
        let mut session = {
            let Some(_ro) = ReadOnly::new(dir.path()) else {
                return;
            };
            match open_session(&tarball, false, true, &mut std::io::Cursor::new("")) {
                Ok(ResolveResult::Session(s)) => *s,
                _ => panic!("--yes resumes the saved session"),
            }
        };
        let failure = session.autosave_state().clone();
        assert!(
            matches!(failure, AutosaveState::Failed { .. }),
            "{failure:?}"
        );

        let line = launch_check(&mut session, &tarball);
        assert!(line.contains(RESUMED_WARNING), "{line}");
        assert!(!line.contains("Session saved to"), "{line}");
        assert_eq!(*session.autosave_state(), failure);
        assert!(
            !session.has_unsaved_change(),
            "the resume write never marks a change unsaved"
        );
        assert!(!matches!(
            session_exit_check(&session),
            ExitCheck::Unsaved { .. }
        ));

        // The resume write's failure was permanent, so the next change's
        // save is skipped even with the directory writable again: the
        // failure stands, the change is unsaved, and the file still holds
        // the session as resumed.
        assert!(
            matches!(
                failure,
                AutosaveState::Failed {
                    retrying: false,
                    ..
                }
            ),
            "{failure:?}"
        );
        session.undo().unwrap();
        assert_eq!(*session.autosave_state(), failure);
        assert!(session.has_unsaved_change(), "the skipped save is unsaved");
        let sidecar = inspectah_refine::autosave::session_file_path(&tarball);
        assert_eq!(std::fs::read(&sidecar).unwrap(), older, "the older file");
        assert!(matches!(
            session_exit_check(&session),
            ExitCheck::Unsaved { .. }
        ));
    }

    #[test]
    fn the_stop_line_follows_the_save_state() {
        let (dir, tarball, mut session) = fresh_config_session();
        let sidecar = inspectah_refine::autosave::session_file_path(&tarball);

        // No change: nothing.
        assert_eq!(session_exit_check(&session), ExitCheck::Clean);
        assert_eq!(exit_line(&ExitCheck::Clean, &tarball), None);

        // A saved change: the saved line.
        session.apply(exclude_config()).unwrap();
        let check = session_exit_check(&session);
        assert_eq!(check, ExitCheck::Saved);
        assert_eq!(
            exit_line(&check, &tarball).unwrap(),
            format!(
                "Your changes are saved in {}. Run inspectah refine {} again to resume them.",
                sidecar.display(),
                tarball.display()
            )
        );

        // An Undo back to the defaults whose write fails: the unsaved
        // warning, and the file still holds the change.
        let Some(_ro) = ReadOnly::new(dir.path()) else {
            return;
        };
        session.undo().unwrap();
        assert!(!session.is_dirty(), "back to the defaults");
        let check = session_exit_check(&session);
        let ExitCheck::Unsaved { path, .. } = &check else {
            panic!("expected the unsaved warning, got {check:?}");
        };
        assert_eq!(*path, sidecar.display().to_string());
        let line = exit_line(&check, &tarball).unwrap();
        assert!(
            line.starts_with(&format!(
                "Warning: your latest changes were not saved to {} (",
                sidecar.display()
            )),
            "{line}"
        );
        assert!(line.ends_with("starts from the last session that was saved, if any."));
        assert!(
            !line.contains("export") && !line.contains("/api/tarball"),
            "{line}"
        );
        let saved = inspectah_refine::autosave::load_session(&tarball)
            .unwrap()
            .unwrap();
        assert_eq!(
            (saved.timeline.len(), saved.cursor),
            (1, 1),
            "the older timeline"
        );
    }

    #[test]
    fn a_failed_reset_back_to_the_defaults_is_unsaved() {
        let (dir, tarball, mut session) = fresh_config_session();
        session.apply(exclude_config()).unwrap();
        let Some(_ro) = ReadOnly::new(dir.path()) else {
            return;
        };
        session.reset().unwrap();
        assert!(!session.is_dirty());
        assert!(matches!(
            session_exit_check(&session),
            ExitCheck::Unsaved { .. }
        ));
        let saved = inspectah_refine::autosave::load_session(&tarball)
            .unwrap()
            .unwrap();
        assert_eq!(
            (saved.timeline.len(), saved.cursor),
            (1, 1),
            "the older timeline"
        );
    }

    /// A `SetInclude` on `STATE_ROW_UNIT`.
    fn set_unit(include: bool) -> inspectah_refine::types::RefinementOp {
        use inspectah_core::types::units::UnitName;
        use inspectah_refine::types::{ItemId, RefinementOp};
        RefinementOp::SetInclude {
            item_id: ItemId::Unit {
                unit: UnitName::try_from(STATE_ROW_UNIT.to_string()).unwrap(),
            },
            include,
            acknowledged: false,
        }
    }

    /// A unit-only change is a decision like any other: once saved, the
    /// stop line names the session file, and a return to the defaults
    /// stops silently.
    #[test]
    fn a_saved_unit_only_change_gives_the_saved_line() {
        let dir = tempfile::tempdir().unwrap();
        let tarball = dir.path().join("test.tar.gz");
        write_units_tarball(&tarball);
        let mut session = inspectah_refine::tarball::from_tarball(&tarball).unwrap();
        session.set_tarball_path(tarball.clone());
        let sidecar = inspectah_refine::autosave::session_file_path(&tarball);

        session.apply(set_unit(false)).unwrap();
        assert!(!session.has_unsaved_change());
        let check = session_exit_check(&session);
        assert_eq!(check, ExitCheck::Saved);
        assert_eq!(
            exit_line(&check, &tarball).unwrap(),
            format!(
                "Your changes are saved in {}. Run inspectah refine {} again to resume them.",
                sidecar.display(),
                tarball.display()
            )
        );

        session.undo().unwrap();
        assert_eq!(session_exit_check(&session), ExitCheck::Clean, "Undo");

        session.redo().unwrap();
        assert_eq!(session_exit_check(&session), ExitCheck::Saved, "Redo");
        session.reset().unwrap();
        assert_eq!(session_exit_check(&session), ExitCheck::Clean, "Reset");
    }

    /// A resumed unit-only session with no further change still holds
    /// decisions, so it stops with the saved line.
    #[test]
    fn a_resumed_unit_only_session_gives_the_saved_line() {
        let dir = tempfile::tempdir().unwrap();
        let tarball = dir.path().join("test.tar.gz");
        write_units_tarball(&tarball);
        write_sidecar_excluding_unit(&tarball, "Unit");
        let session = match open_session(&tarball, false, true, &mut std::io::Cursor::new("")) {
            Ok(ResolveResult::Session(s)) => *s,
            _ => panic!("--yes resumes the saved session"),
        };
        assert_eq!(
            *session.autosave_state(),
            AutosaveState::Saved,
            "the resume write succeeds"
        );
        assert_eq!(session_exit_check(&session), ExitCheck::Saved);
    }

    const DROP_IN_ROW: &str = "/etc/systemd/system/httpd.service.d/limits.conf";
    const VENV_ROW: &str = "/opt/app/venv";

    /// A tarball with one included row of each decision family the change
    /// summary does not list: a drop-in under an included unit, the
    /// default target, a Flatpak, a language package that can be pinned,
    /// and a local user whose delivery can be switched.
    fn write_families_tarball(path: &Path) {
        use inspectah_core::types::Disposition;
        use inspectah_core::types::containers::{ContainerSection, FlatpakApp};
        use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmItem, NonRpmSoftwareSection};
        use inspectah_core::types::units::{
            DefaultTarget, PresetDefault, SystemdDropIn, TargetUnit, UnitFragment, UnitName,
            UnitSection, UnitState, UnitStateChange, UnitSubject,
        };
        use inspectah_core::types::users::UserGroupSection;

        let target_name = UnitName::try_from("graphical.target".to_string()).unwrap();
        let target = TargetUnit::try_from(
            UnitSubject::new(
                target_name.clone(),
                UnitFragment::Vendor {
                    file: target_name,
                    owning_package: None,
                },
            )
            .unwrap(),
        )
        .expect("a target");
        let mut snap = redacted_snapshot();
        snap.units = Some(UnitSection {
            state_changes: vec![
                UnitStateChange::new(
                    test_carried_unit(
                        UnitName::try_from(STATE_ROW_UNIT.to_string()).unwrap(),
                        None,
                    ),
                    UnitState::Enabled,
                    Some(PresetDefault::Disable),
                )
                .unwrap(),
            ],
            drop_ins: vec![SystemdDropIn {
                unit: STATE_ROW_UNIT.into(),
                path: DROP_IN_ROW.into(),
                content: "[Service]\nLimitNOFILE=65536\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            default_target: Some(DefaultTarget {
                target,
                disposition: Disposition::included(),
                aggregate: None,
                values: None,
            }),
            ..Default::default()
        });
        snap.containers = Some(ContainerSection {
            flatpak_apps: vec![FlatpakApp {
                app_id: "org.example.App".into(),
                remote: "flathub".into(),
                branch: "stable".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: VENV_ROW.into(),
                name: "venv".into(),
                method: inspectah_core::util::METHOD_PYTHON_VENV.into(),
                confidence: "high".into(),
                disposition: Disposition::included(),
                packages: vec![LanguagePackage {
                    name: "requests".into(),
                    version: "2.31.0".into(),
                    pinned: false,
                }],
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.users_groups = Some(UserGroupSection {
            users: vec![serde_json::json!({
                "name": "alice",
                "uid": 1001,
                "gid": 1001,
                "include": true,
                "home": "/home/alice",
                "shell": "/bin/bash",
                "source": "custom",
                "primary_group": "alice",
            })],
            ..Default::default()
        });
        snap.baseline = inspectah_core::baseline::BaselineData {
            image_digest: "sha256:test".into(),
            packages: Default::default(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        write_snapshot_tarball(path, &snap);
    }

    /// One change in each family `write_families_tarball` holds, and the
    /// change that takes it back to the default.
    fn family_changes() -> Vec<(
        &'static str,
        inspectah_refine::types::RefinementOp,
        inspectah_refine::types::RefinementOp,
    )> {
        use inspectah_core::types::users::LocalUserDelivery;
        use inspectah_refine::types::{ItemId, RefinementOp};

        let set = |item_id: ItemId, include| RefinementOp::SetInclude {
            item_id,
            include,
            acknowledged: false,
        };
        let drop_in = || ItemId::DropIn {
            path: DROP_IN_ROW.into(),
        };
        let flatpak = || ItemId::Flatpak {
            app_id: "org.example.App".into(),
            remote: "flathub".into(),
            branch: "stable".into(),
        };
        let pin = |pinned| RefinementOp::SetPackagePin {
            item_id: ItemId::LanguagePackage {
                ecosystem: "pip".into(),
                env_path: VENV_ROW.into(),
                package: "requests".into(),
                version: "2.31.0".into(),
            },
            pinned,
        };
        let delivery = |delivery| RefinementOp::SetLocalUserDelivery { delivery };
        vec![
            ("drop-in", set(drop_in(), false), set(drop_in(), true)),
            ("pin", pin(true), pin(false)),
            (
                "user delivery",
                delivery(LocalUserDelivery::Image),
                delivery(LocalUserDelivery::Provisioning),
            ),
            (
                "default target",
                set(ItemId::DefaultTarget, false),
                set(ItemId::DefaultTarget, true),
            ),
            ("flatpak", set(flatpak(), false), set(flatpak(), true)),
        ]
    }

    /// A saved change in any family is a decision: the stop line names the
    /// session file, and an Undo, an inverse change or a Reset back to the
    /// defaults stops silently.
    #[test]
    fn a_saved_change_in_any_family_gives_the_saved_line() {
        for (family, change, inverse) in family_changes() {
            let dir = tempfile::tempdir().unwrap();
            let tarball = dir.path().join("test.tar.gz");
            write_families_tarball(&tarball);
            let mut session = inspectah_refine::tarball::from_tarball(&tarball).unwrap();
            session.set_tarball_path(tarball.clone());
            let sidecar = inspectah_refine::autosave::session_file_path(&tarball);
            assert_eq!(session_exit_check(&session), ExitCheck::Clean, "{family}");

            session
                .apply(change)
                .unwrap_or_else(|e| panic!("{family}: {e:?}"));
            assert_eq!(
                session.timeline_len(),
                1,
                "{family}: the change is recorded"
            );
            assert!(!session.has_unsaved_change(), "{family}");
            let check = session_exit_check(&session);
            assert_eq!(check, ExitCheck::Saved, "{family}");
            assert_eq!(
                exit_line(&check, &tarball).unwrap(),
                format!(
                    "Your changes are saved in {}. Run inspectah refine {} again to resume them.",
                    sidecar.display(),
                    tarball.display()
                ),
                "{family}"
            );

            session.undo().unwrap();
            assert_eq!(
                session_exit_check(&session),
                ExitCheck::Clean,
                "{family}: Undo"
            );
            session.redo().unwrap();
            assert_eq!(
                session_exit_check(&session),
                ExitCheck::Saved,
                "{family}: Redo"
            );

            session
                .apply(inverse)
                .unwrap_or_else(|e| panic!("{family} inverse: {e:?}"));
            assert_eq!(
                session.timeline_len(),
                2,
                "{family}: the inverse is recorded"
            );
            assert_eq!(
                session_exit_check(&session),
                ExitCheck::Clean,
                "{family}: the inverse change"
            );

            session.undo().unwrap();
            session.reset().unwrap();
            assert_eq!(
                session_exit_check(&session),
                ExitCheck::Clean,
                "{family}: Reset"
            );
        }
    }

    /// A resumed session holding a change in any family, with no further
    /// change, stops with the saved line.
    #[test]
    fn a_resumed_change_in_any_family_gives_the_saved_line() {
        use inspectah_refine::types::TimelineEntry;

        for (family, change, _) in family_changes() {
            let dir = tempfile::tempdir().unwrap();
            let tarball = dir.path().join("test.tar.gz");
            write_families_tarball(&tarball);
            let state = inspectah_refine::autosave::SessionState {
                schema_version: 3,
                tarball_path: tarball.clone(),
                tarball_hash: inspectah_refine::autosave::compute_tarball_hash(&tarball).unwrap(),
                timeline: vec![TimelineEntry::Op(change)],
                cursor: 1,
                saved_at: "2026-12-14T00:00:00Z".into(),
            };
            inspectah_refine::autosave::save_session(&state, &tarball).unwrap();
            let session = match open_session(&tarball, false, true, &mut std::io::Cursor::new("")) {
                Ok(ResolveResult::Session(s)) => *s,
                _ => panic!("{family}: --yes resumes the saved session"),
            };
            assert_eq!(
                *session.autosave_state(),
                AutosaveState::Saved,
                "{family}: the resume write succeeds"
            );
            assert_eq!(session_exit_check(&session), ExitCheck::Saved, "{family}");
        }
    }

    /// A family the summary does not list keeps the unsaved warning's
    /// precedence: a change whose write fails is unsaved.
    #[test]
    fn an_unsaved_change_in_any_family_is_unsaved() {
        let (family, change, _) = family_changes().swap_remove(0);
        let dir = tempfile::tempdir().unwrap();
        let tarball = dir.path().join("test.tar.gz");
        write_families_tarball(&tarball);
        let mut session = inspectah_refine::tarball::from_tarball(&tarball).unwrap();
        session.set_tarball_path(tarball.clone());
        let Some(_ro) = ReadOnly::new(dir.path()) else {
            return;
        };
        session.apply(change).unwrap();
        assert!(session.has_unsaved_change(), "{family}");
        assert!(
            matches!(session_exit_check(&session), ExitCheck::Unsaved { .. }),
            "{family}"
        );
    }

    #[test]
    fn a_held_lock_gives_the_could_not_be_checked_line() {
        let (_dir, tarball, session) = fresh_config_session();
        let session = Mutex::new(session);
        let _held = session.lock().unwrap();
        let check = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(exit_check(&session));
        assert_eq!(check, ExitCheck::Unknown);
        assert_eq!(
            exit_line(&check, &tarball).unwrap(),
            format!(
                "Warning: a request still held the session after {}s, so the save state \
                 could not be checked.",
                POST_SERVE_LOCK_WAIT.as_secs()
            )
        );
    }

    /// `axum::serve` gives no way to make it fail, so both endings are
    /// checked on tasks that stand in for the server.
    #[test]
    fn a_server_that_ends_on_its_own_ends_the_caller_the_same_way() {
        use std::panic::AssertUnwindSafe;

        let rt = tokio::runtime::Runtime::new().unwrap();

        let failed = rt.spawn(async { Err(std::io::Error::other("accept failed")) });
        let err = server_result(rt.block_on(failed)).expect_err("the server's error");
        assert_eq!(err.to_string(), "accept failed");

        let panicked = rt.spawn(async { std::panic::panic_any("server panicked") });
        let joined = rt.block_on(panicked);
        let payload = std::panic::catch_unwind(AssertUnwindSafe(|| server_result(joined)))
            .expect_err("the server's panic carries on");
        assert_eq!(payload.downcast_ref(), Some(&"server panicked"));
    }
}
