//! Filming a web page (`project {action:"record"}`, steps shoot, look, do, take, sign_in and wrap): kino
//! opens the page in its own browser behind all windows, tries things with the camera off, then
//! films one clip from a finished list of actions (shoot_take.rs).
//!
//! The person allows each address once per video, and each press of a button that sends, deletes,
//! pays or publishes (shoot_press.rs). There is one shoot at a time. It ends at wrap, when its
//! agent is silent for ten minutes, or when a call is dropped.

use std::collections::HashMap;
use std::net::{IpAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use kino_platform::browser::{BrowserHelper, BrowserOpen};
use kino_platform::{CancellationToken, HelperDiscovery, HelperKind};
use kino_store::{CachePruner, FILM_SITE, read_runtime_file};
use serde_json::{Value, json};
use tokio::sync::{Mutex, OwnedMutexGuard};
use url::Url;

use crate::AgentService;
use crate::approvals::ask;
use crate::record_ask::person_says;
use crate::shoot_actions::{
    Call, End, Page, origin_of, page_words, read_actions, refusal, site_of,
};
use crate::shoot_screen::{ShootHand, ShootNow, ShootScreen, ShootWish, clips_shown};
use crate::shoot_store;
use crate::types::{AgentError, CallerContext, ToolResponse};

const MOST_CLIPS: usize = 12;
/// A shoot nobody used for this long ends by itself.
const SILENCE: Duration = Duration::from_secs(600);
/// The same while the person signs in: a code by mail can take a while.
const SIGN_IN_SILENCE: Duration = Duration::from_secs(1800);
/// How long one call waits for the person to sign in. Agent apps give up on longer calls.
const SIGN_IN_WAIT: Duration = Duration::from_secs(50);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Shoot,
    Look,
    Do,
    Take,
    SignIn,
    Wrap,
}

pub(crate) const STEPS: [(&str, Step); 6] = [
    ("shoot", Step::Shoot),
    ("look", Step::Look),
    ("do", Step::Do),
    ("take", Step::Take),
    ("sign_in", Step::SignIn),
    ("wrap", Step::Wrap),
];

/// The step a call names, when it is one of a shoot.
pub(crate) fn step_of(options: &Value) -> Option<Step> {
    let name = options["step"].as_str()?;
    STEPS
        .iter()
        .find(|(step, _)| *step == name)
        .map(|(_, step)| *step)
}

/// How a shoot runs. Tests change it.
#[derive(Clone)]
struct Setup {
    /// The kino-browser to use instead of the one next to kino.
    helper: Option<PathBuf>,
    /// How long a clip stays still before the first action and after the last.
    hold: Duration,
    /// A pause longer than this ends the actions, so that the agent's call does not hang.
    longest_pause: Duration,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            helper: None,
            hold: Duration::from_secs(1),
            longest_pause: Duration::from_secs(120),
        }
    }
}

/// The one shoot of this kino.
#[derive(Default)]
pub(crate) struct Shoots {
    pub(crate) open: Arc<Mutex<Option<Shoot>>>,
    /// What the app shows of it (shoot_screen.rs).
    pub(crate) screen: StdMutex<Option<ShootScreen>>,
    /// Its browser, for the Done button of a sign-in, which waits for no step.
    pub(crate) browser: StdMutex<Option<Arc<BrowserHelper>>>,
    setup: StdMutex<Setup>,
    /// The person wrote something while the step that runs now was at work.
    pub(crate) spoke: AtomicBool,
    /// The recording a take runs now, for when that take ends in a panic.
    pub(crate) filming: StdMutex<Option<String>>,
    /// Where kino's own server listens in this process, 0 for no server.
    pub(crate) own_port: AtomicU16,
}

pub(crate) struct Shoot {
    id: String,
    pub(crate) project: String,
    /// The addresses the person allowed. The page cannot leave them.
    pub(crate) origins: Vec<String>,
    /// The page's cookies and saved data, deleted when the shoot ends (shoot_store.rs).
    store: String,
    pub(crate) page: Page,
    pub(crate) clips: Vec<Clip>,
    pub(crate) hold: Duration,
    /// A sign_in answered before the person was done.
    signs_in: bool,
    last_used: Instant,
}

pub(crate) struct Clip {
    pub name: String,
    pub state: ClipState,
    /// Earlier takes and takes the person stopped, deleted at the end when nothing uses them.
    pub older: Vec<String>,
}

pub(crate) enum ClipState {
    Planned,
    Filmed { media_id: String, seconds: f64 },
}

pub(crate) fn wrong(message: impl Into<String>) -> AgentError {
    AgentError::InvalidInput(message.into())
}

/// Cancels a call's work when the call itself is dropped.
struct WhenDropped(CancellationToken);

impl Drop for WhenDropped {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Runs one step. The work goes on in a task of its own, so a call dropped halfway still ends
/// its recording and closes its window.
pub(crate) async fn step(
    svc: &AgentService,
    caller: &CallerContext,
    input: &Value,
    step: Step,
    project: Option<String>,
) -> Result<ToolResponse, AgentError> {
    // The person pressed Allow just now, and that yes is saved. These words are the answer.
    if caller.approved.is_some() {
        return Ok(ToolResponse::ok(
            json!({ "status": "allowed" }),
            "nothing was opened, filmed or pressed by this answer. Go on the way the answer that asked said.",
        ));
    }
    let project = project.ok_or_else(|| {
        wrong("A shoot belongs to a video, and no video is open. Open or make one first (project {action:\"open\"} or {action:\"create\"}).")
    })?;
    let shoots = svc.shoots();
    let Ok(mut open) = shoots.open.clone().try_lock_owned() else {
        return Err(AgentError::Locked(
            "kino is still busy with a step of a shoot. Wait for its answer, then send this again."
                .into(),
        ));
    };
    shoots.spoke.store(false, Ordering::Relaxed);
    match open.as_ref() {
        Some(shoot) if shoot.project != project => {
            return Err(AgentError::Locked(
                "Another video is being filmed, and there is one shoot at a time. Wait until it wraps, then send this again.".into(),
            ));
        }
        None if step != Step::Shoot => {
            return Err(wrong(
                "No shoot is open. Start with project {action:\"record\", options:{step:\"shoot\", url, clips:[\"<what it shows>\"]}}.",
            ));
        }
        _ => {}
    }
    let dropped = CancellationToken::new();
    let _guard = WhenDropped(dropped.clone());
    let call = Call {
        svc: svc.clone(),
        caller: caller.clone(),
        input: input.clone(),
        project,
        dropped,
    };
    let work = tokio::spawn(async move {
        let answer = run(&call, step, &mut open).await;
        if call.svc.shoot_wish() == Some(ShootWish::Stop)
            && let Some(shoot) = open.take()
        {
            return Ok(shoot.stopped_by_person(&call.svc).await);
        }
        let gone = match open.as_mut() {
            Some(shoot) => {
                shoot.last_used = Instant::now();
                call.dropped.is_canceled() || !shoot.page.browser.is_open().await
            }
            None => false,
        };
        if gone && let Some(shoot) = open.take() {
            let page = shoot.page.browser.clone();
            let crashed = !page.is_open().await;
            shoot.close(&call.svc).await;
            if crashed {
                let why = answer
                    .as_ref()
                    .map_or_else(ToString::to_string, |a| a.text.clone());
                return Err(wrong(format!(
                    "{why}\nkino's browser closed, and the shoot ended with it. Start again with step shoot."
                )));
            }
        }
        answer
    });
    match work.await {
        Ok(answer) => answer,
        Err(error) => {
            let film = shoots.filming.lock().ok().and_then(|mut film| film.take());
            if let Some(id) = film {
                svc.recorder().throw_away(svc, &id).await;
            }
            if let Some(shoot) = shoots.open.lock().await.take() {
                shoot.close(svc).await;
            }
            Err(AgentError::Internal(format!(
                "the shoot ended by an error in kino: {error}"
            )))
        }
    }
}

/// The person can close the sign-in window with no step running. The app then shows it at once.
async fn notice_closed_window(svc: AgentService, browser: Arc<BrowserHelper>) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if !svc.person_signs_in() {
            return;
        }
        match browser.signs_in().await {
            Ok(true) => {}
            Ok(false) => {
                return svc.show_shoot(|screen| {
                    if screen.now == ShootNow::SigningIn {
                        screen.now = ShootNow::GettingReady;
                    }
                });
            }
            Err(_) if browser.is_open().await => {}
            Err(_) => return browser_quit(&svc, &browser).await,
        }
    }
}

/// kino's browser quit while the person signed in. A step that waits for them ends the shoot
/// itself; with none, this does, and the agent's next answer says so.
async fn browser_quit(svc: &AgentService, browser: &Arc<BrowserHelper>) {
    let mut open = svc.shoots().open.clone().lock_owned().await;
    let Some(shoot) = open.take_if(|shoot| Arc::ptr_eq(&shoot.page.browser, browser)) else {
        return;
    };
    let project = shoot.project.clone();
    let told = shoot.wrap(svc).await.text;
    let line = crate::notes::inbox_entry(
        "stop",
        format!(
            "kino's browser quit while the person signed in, and the shoot ended with it. Start again with step shoot. {told}"
        ),
    );
    let state = svc.agent_state();
    let saved = state.update(&project, |state| state.inbox.push(line)).await;
    if let Err(error) = saved {
        eprintln!("kino: the agent was not told that kino's browser quit: {error}");
    }
}

type Open = OwnedMutexGuard<Option<Shoot>>;

async fn run(call: &Call, step: Step, open: &mut Open) -> Result<ToolResponse, AgentError> {
    if let Some(no) = call.refused().await? {
        if let Some(shoot) = open.take() {
            shoot.close(&call.svc).await;
        }
        return Ok(no);
    }
    if step != Step::SignIn
        && let Some(shoot) = open.as_mut()
    {
        shoot.page_is_back(&call.svc).await?;
    }
    let options = &call.input["options"];
    if step == Step::Shoot {
        return begin(call, options, open).await;
    }
    if step == Step::Wrap {
        let shoot = open.take().ok_or_else(|| wrong("No shoot is open."))?;
        return Ok(shoot.wrap(&call.svc).await);
    }
    let shoot = open.as_mut().ok_or_else(|| wrong("No shoot is open."))?;
    match step {
        Step::Look => shoot.look(call, String::new()).await,
        Step::Take => shoot.take(call, options).await,
        Step::SignIn => shoot.sign_in(call).await,
        _ => shoot.explore(call, options).await,
    }
}

/// shoot {url, clips, width?, height?}: asks the person, then opens the page. Sent again for the
/// same video it opens another page and keeps the clips.
async fn begin(call: &Call, options: &Value, open: &mut Open) -> Result<ToolResponse, AgentError> {
    let url = read_address(options)?;
    let origin = url.origin().ascii_serialization();
    let names = read_clips(options, open.is_none())?;
    // The same limits as kino-browser's, checked while the page before is still open.
    let side = |key: &str, usual: f64, least: f64, most: f64| match &options[key] {
        Value::Null => Ok(usual),
        value => (value.as_f64().filter(|side| (least..=most).contains(side))).ok_or_else(|| {
            wrong(format!(
                "{key} is a number of points from {least} to {most}."
            ))
        }),
    };
    let size = (
        side("width", 1280.0, 320.0, 3840.0)?,
        side("height", 800.0, 240.0, 2400.0)?,
    );
    if is_kino(&call.svc, &url).await {
        return Err(wrong(
            "That address is kino itself, and a page there could press Allow. Film another address.",
        ));
    }
    let site = site_of(&origin);
    let question = ask(
        FILM_SITE,
        format!("filming {site}"),
        Some(vec![format!("site:{origin}")]),
    )
    .with_facts(json!({ "site": site }));
    let after =
        "Nothing is open or filmed yet, also when they allow it: then send this shoot again.";
    let project = Some(call.project.as_str());
    if let Some(answer) = person_says(
        &call.svc,
        &call.caller,
        question,
        project,
        &call.input,
        after,
    )
    .await?
    {
        return Ok(answer);
    }

    let setup = call.svc.shoots().setup.lock().expect("shoot setup").clone();
    let browser = Arc::new(BrowserHelper::new(browser_binary(&call.svc, setup.helper)?));
    let before = open.take();
    let first = before.is_none();
    let (id, mut origins, store, mut clips) = match before {
        Some(old) => {
            old.page.browser.close().await;
            (old.id, old.origins, old.store, old.clips)
        }
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            (id.clone(), Vec::new(), id, Vec::new())
        }
    };
    if !origins.contains(&origin) {
        origins.push(origin.clone());
    }
    for name in names {
        find_clip(&mut clips, &name);
    }
    let page = Page {
        browser: browser.clone(),
        window: 0,
        size,
        url: url.to_string(),
        shoot: id.clone(),
        items: Vec::new(),
        trail: String::new(),
        known: HashMap::new(),
        hand: (size.0 / 2.0, size.1 * 0.6),
        notes: Vec::new(),
    };
    let shoot = Shoot {
        id: id.clone(),
        project: call.project.clone(),
        origins: origins.clone(),
        store: store.clone(),
        page,
        clips,
        hold: setup.hold,
        signs_in: false,
        last_used: Instant::now(),
    };
    shoot_store::remember(&call.svc, &store)?;
    *call.svc.shoots().browser.lock().expect("shoot browser") = Some(browser.clone());
    call.svc.set_shoot_screen(Some(ShootScreen {
        project: call.project.clone(),
        url: url.to_string(),
        size,
        now: ShootNow::GettingReady,
        wish: None,
        clip: None,
        done: (0, 0),
        seconds: 0,
        held: false,
        nobody_waits: false,
        clips: clips_shown(&shoot.clips),
        doing: format!("Opening {site}"),
        hand: ShootHand {
            to: shoot.page.hand,
            ms: 0.0,
        },
        aim: None,
        picture: shoot.picture(&call.svc),
        looks: 0,
    }));
    let stopped = || call.svc.shoot_wish() == Some(ShootWish::Stop);
    if stopped() {
        // Pressed since this step began. The step ends the shoot, and says so.
        **open = Some(shoot);
        return Err(wrong("The person stopped filming."));
    }
    let request = BrowserOpen {
        store,
        url: url.into(),
        origins,
        width: size.0,
        height: size.1,
    };
    let answer = match browser.open(&request).await {
        Ok(answer) => answer,
        Err(_) if stopped() => {
            **open = Some(shoot);
            return Err(wrong("The person stopped filming."));
        }
        Err(error) => {
            // Nothing is on the page, so nothing stays open for it.
            let ended = shoot.wrap(&call.svc).await.text;
            return Err(wrong(format!(
                "{}. The shoot ended with it: start again with step shoot. {ended}",
                refusal(&error)
            )));
        }
    };
    let shoot = open.insert(shoot);
    shoot.page.window = answer.window.unwrap_or_default();
    if first {
        tokio::spawn(end_when_silent(call.svc.clone(), id));
    }
    if let Err(why) = shoot.page.arrived(&answer) {
        return Err(wrong(format!("The page did not open: {why}.")));
    }
    let status = match answer.status {
        Some(status) if status >= 400 => format!(" The site answered with error {status}."),
        _ => String::new(),
    };
    let names: Vec<&str> = shoot.clips.iter().map(|clip| clip.name.as_str()).collect();
    let said = format!(
        "The page is open, with the camera off.{status} Clips: {}. Try the way with step do, film each clip with step take, then wrap.",
        names.join("; ")
    );
    shoot.look(call, said).await
}

/// The address of a shoot. Without a scheme a place on this Mac or network is http.
fn read_address(options: &Value) -> Result<Url, AgentError> {
    let text = options["url"].as_str().map(str::trim).unwrap_or_default();
    if text.is_empty() {
        return Err(wrong(
            "shoot needs url, the address to film, for example http://localhost:3000.",
        ));
    }
    let full = if text.contains("://") {
        text.to_string()
    } else {
        let host = text.split(['/', ':']).next().unwrap_or_default();
        let near =
            host == "localhost" || host.ends_with(".local") || host.parse::<IpAddr>().is_ok();
        format!("{}://{text}", if near { "http" } else { "https" })
    };
    Url::parse(&full)
        .ok()
        .filter(|url| origin_of(url.as_str()).is_some() && url.host_str().is_some())
        .ok_or_else(|| wrong("url must be an http or https address."))
}

fn read_clips(options: &Value, needed: bool) -> Result<Vec<String>, AgentError> {
    let list = options["clips"].as_array().cloned().unwrap_or_default();
    let names: Vec<String> = (list.iter().filter_map(Value::as_str))
        .map(|name| page_words(name, 80))
        .filter(|name| !name.is_empty())
        .collect();
    if names.len() != list.len() || names.len() > MOST_CLIPS || (needed && names.is_empty()) {
        return Err(wrong(format!(
            "clips is a list of 1 to {MOST_CLIPS} names, each a few words for what the clip shows (\"Make a new project\")."
        )));
    }
    Ok(names)
}

/// The clip with this name, added when it is new.
pub(crate) fn find_clip<'a>(clips: &'a mut Vec<Clip>, name: &str) -> &'a mut Clip {
    let at = clips
        .iter()
        .position(|clip| clip.name == name)
        .unwrap_or_else(|| {
            clips.push(Clip {
                name: name.into(),
                state: ClipState::Planned,
                older: Vec::new(),
            });
            clips.len() - 1
        });
    &mut clips[at]
}

/// Whether an address is the server of this kino, by any of this Mac's names and numbers.
async fn is_kino(svc: &AgentService, url: &Url) -> bool {
    let port = url.port_or_known_default();
    let here = svc.shoots().own_port.load(Ordering::Relaxed);
    // The file tells of a server in another process.
    let there = || {
        let kino = read_runtime_file(&svc.config().data_dir.join("runtime.json"))?;
        Url::parse(&kino.origin).ok()?.port_or_known_default()
    };
    if port != Some(here) && port != there() {
        return false;
    }
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    let Ok(places) = tokio::net::lookup_host((host, port.unwrap_or(80))).await else {
        return false;
    };
    // An address this Mac can listen on is its own.
    let own =
        |ip: IpAddr| ip.is_loopback() || ip.is_unspecified() || UdpSocket::bind((ip, 0)).is_ok();
    places
        .into_iter()
        .any(|place| own(place.ip().to_canonical()))
}

pub(crate) fn browser_binary(
    svc: &AgentService,
    chosen: Option<PathBuf>,
) -> Result<PathBuf, AgentError> {
    if let Some(path) = chosen {
        return Ok(path);
    }
    HelperDiscovery::for_current_process(svc.config().repo_root.clone())
        .resolve(HelperKind::Browser)
        .ok_or_else(|| {
            wrong("The kino-browser helper is missing from this kino; reinstall the app.")
        })
}

/// Ends the shoot `id` once its agent was silent for ten minutes.
async fn end_when_silent(svc: AgentService, id: String) {
    loop {
        tokio::time::sleep(SILENCE / 20).await;
        if svc.shoots().close_if_silent(&svc, &id, SILENCE).await {
            return;
        }
    }
}

impl AgentService {
    pub(crate) fn longest_pause(&self) -> Duration {
        let setup = self.shoots().setup.lock().expect("shoot setup");
        setup.longest_pause
    }
}

impl Shoots {
    /// Uses this helper, and no still moments at the ends of a clip.
    #[cfg(test)]
    fn stand_in(&self, helper: PathBuf) {
        let hold = Duration::ZERO;
        *self.setup.lock().unwrap() = Setup {
            helper: Some(helper),
            hold,
            ..Setup::default()
        };
    }

    /// The person did something, so the shoot is not silent. A step that runs counts by itself.
    pub(crate) fn used_now(&self) {
        if let Ok(mut open) = self.open.try_lock()
            && let Some(shoot) = open.as_mut()
        {
            shoot.last_used = Instant::now();
        }
    }

    /// True when the shoot `id` is over, by this call or before.
    async fn close_if_silent(&self, svc: &AgentService, id: &str, silence: Duration) -> bool {
        let Ok(mut open) = self.open.clone().try_lock_owned() else {
            return false;
        };
        match open.as_ref() {
            Some(shoot) if shoot.id == id => {
                let quiet = shoot.last_used.elapsed();
                let signs_in = quiet < silence.max(SIGN_IN_SILENCE)
                    && shoot.signs_in
                    && shoot.page.browser.signs_in().await.unwrap_or(false);
                if quiet < silence || signs_in {
                    return false;
                }
            }
            _ => return true,
        }
        if let Some(shoot) = open.take() {
            shoot.close(svc).await;
        }
        true
    }
}

impl Shoot {
    /// The page's names and picture, after what `said` tells.
    pub(crate) async fn look(
        &mut self,
        call: &Call,
        said: String,
    ) -> Result<ToolResponse, AgentError> {
        let picture = self.picture(&call.svc);
        if let Some(folder) = picture.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let page = &mut self.page;
        let seen = page
            .look(&picture)
            .await
            .map_err(|error| wrong(format!("{}.", refusal(&error))))?;
        let mut text = vec![said];
        call.svc.show_shoot(|screen| {
            screen.url.clone_from(&page.url);
            screen.looks += 1;
        });
        text.append(&mut page.notes);
        text.push(seen);
        text.retain(|line| !line.is_empty());
        let data = json!({ "url": page.url, "path": picture });
        let mut answer = ToolResponse::ok(data, text.join("\n"));
        crate::look::attach_pictures(&mut answer, &call.input)?;
        Ok(answer)
    }

    /// Before any step but sign_in: refused while the person still has the page.
    async fn page_is_back(&mut self, svc: &AgentService) -> Result<(), AgentError> {
        if !self.signs_in {
            return Ok(());
        }
        let browser = &self.page.browser;
        let failed = |error| wrong(format!("{}.", refusal(&error)));
        if browser.signs_in().await.map_err(failed)? {
            return Err(AgentError::Locked(
                "The person is still signing in, in kino's browser in front of them. Send sign_in to wait on."
                    .into(),
            ));
        }
        // This waits until the cookies are kept.
        browser.sign_in(false).await.map_err(failed)?;
        self.signs_in = false;
        svc.show_shoot(|screen| screen.now = ShootNow::GettingReady);
        Ok(())
    }

    /// sign_in: gives the page to the person until they press Done or close its window. kino reads
    /// and films nothing meanwhile.
    async fn sign_in(&mut self, call: &Call) -> Result<ToolResponse, AgentError> {
        let browser = self.page.browser.clone();
        let failed = |error| wrong(format!("{}.", refusal(&error)));
        // Sent again to wait on, it does not bring back a page the person is done with.
        if !self.signs_in {
            // No recording may see the page. This comes first, so that none starts from here on.
            call.svc.show_shoot(|screen| {
                screen.now = ShootNow::SigningIn;
                screen.aim = None;
            });
            let shown = match call.svc.recorder().records(&call.svc).await {
                true => Err(wrong(
                    "A recording runs, and it could film what the person types. Stop it first (step stop), then send sign_in again.",
                )),
                false => browser.sign_in(true).await.map_err(failed),
            };
            if let Err(error) = shown {
                (call.svc).show_shoot(|screen| screen.now = ShootNow::GettingReady);
                return Err(error);
            }
            self.signs_in = true;
            tokio::spawn(notice_closed_window(call.svc.clone(), browser.clone()));
        }
        let since = Instant::now();
        while browser.signs_in().await.map_err(failed)? {
            if call.dropped.is_canceled() {
                return Err(wrong("The call was dropped."));
            }
            let pause = call.person_waits().await?;
            if pause.is_some() || since.elapsed() > SIGN_IN_WAIT {
                let why = match pause {
                    Some(pause) => format!(" Also: {}.", pause.why()),
                    None => String::new(),
                };
                let text = format!(
                    "The person is still signing in, in kino's browser in front of them.{why} Tell them to press Done when they are in, then send sign_in again to wait on."
                );
                return Ok(ToolResponse::ok(json!({ "status": "signing_in" }), text));
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        // Also when they closed the window: this waits until the cookies are kept.
        browser.sign_in(false).await.map_err(failed)?;
        self.signs_in = false;
        (call.svc).show_shoot(|screen| screen.now = ShootNow::GettingReady);
        let said = "The person is done with the page. Look whether they are signed in.";
        match self.look(call, said.into()).await {
            // They can have ended on a page of the service they signed in with.
            Err(error) if self.page.browser.is_open().await => {
                let text = format!(
                    "The person is done with the page, but kino cannot read it: {error} Go back with step do, actions:[{{goto:\"{}\"}}], then look whether they are signed in.",
                    self.page.url
                );
                Ok(ToolResponse::ok(json!({ "status": "signed_in" }), text))
            }
            answer => answer,
        }
    }

    /// One picture file for a shoot, replaced by the next look and deleted at the end.
    fn picture(&self, svc: &AgentService) -> PathBuf {
        let looks = CachePruner::new(&svc.config().data_dir).look_dir();
        looks
            .join(&self.project)
            .join(format!("shoot-{}.jpg", self.id))
    }

    /// do {actions}: the same actions as a take, with the camera off.
    async fn explore(&mut self, call: &Call, options: &Value) -> Result<ToolResponse, AgentError> {
        let actions = read_actions(options, false)?;
        match self.page.may_press(call, &actions).await {
            Ok(()) => {}
            Err(End::Asks(mut answer)) => {
                if waits(&answer) {
                    answer
                        .text
                        .push_str(" Nothing was done yet: when they allow it, send this do again.");
                }
                return Ok(*answer);
            }
            Err(End::Failed(why)) => return Err(wrong(format!("{why}."))),
            Err(_) => return Err(wrong("The page is busy. Send this again.")),
        }
        let (done, end) = tokio::select! {
            played = self.page.play(call, &actions, None) => played,
            _ = call.dropped.cancelled() => (0, Some(End::Dropped)),
        };
        let count = format!("{done} of {} actions are done", actions.len());
        let failed = |why: &str| match actions.get(done) {
            Some(action) => format!("{action} did not work: {why}. {count}."),
            None => format!("{why}. {count}."),
        };
        let said = match end {
            None => format!("All {done} actions are done."),
            Some(End::Person(pause)) => format!("kino stopped here: {}. {count}.", pause.why()),
            Some(End::FilmOver) => format!("kino stopped here. {count}."),
            Some(End::Dropped) => return Err(wrong("The call was dropped.")),
            Some(End::Asks(mut answer)) => {
                answer.text = format!("{count}.\n{}", answer.text);
                if let Some(next) = actions.get(done).filter(|_| waits(&answer)) {
                    answer.text.push_str(&format!(
                        " When they allow it, send only what is left, from {next} on: the actions before it are done."
                    ));
                }
                return Ok(*answer);
            }
            Some(End::Failed(why)) if done == 0 => return Err(wrong(failed(&why))),
            Some(End::Failed(why)) => failed(&why),
        };
        self.look(call, said).await
    }

    /// Closes the page, forgets its cookies, and deletes the older takes nothing uses.
    async fn close(self, svc: &AgentService) {
        svc.set_shoot_screen(None);
        *svc.shoots().browser.lock().expect("shoot browser") = None;
        let browser = &self.page.browser;
        browser.close().await;
        // A page's store can only go once the page is closed. This starts the helper once more.
        shoot_store::remove_all(svc, browser).await;
        browser.close().await;
        let _ = std::fs::remove_file(self.picture(svc));
        let kept: Vec<String> = (self.clips.iter())
            .filter_map(|clip| match &clip.state {
                ClipState::Filmed { media_id, .. } => Some(media_id.clone()),
                ClipState::Planned => None,
            })
            .collect();
        let older = self.clips.iter().flat_map(|clip| clip.older.clone());
        let older: Vec<String> = older.filter(|id| !kept.contains(id)).collect();
        if let Ok(unused) = unused(svc, &self.project, older).await {
            let _ = svc.media().drop_made_media(&unused);
        }
    }

    /// wrap: closes the page and lists the clips.
    pub(crate) async fn wrap(self, svc: &AgentService) -> ToolResponse {
        let mut lines = Vec::new();
        let mut clips = Vec::new();
        for clip in &self.clips {
            let ClipState::Filmed { media_id, seconds } = &clip.state else {
                lines.push(format!("{}: not filmed", clip.name));
                clips.push(json!({ "name": clip.name }));
                continue;
            };
            let src = format!("/api/media/{media_id}");
            lines.push(format!("{}: {seconds:.1} s, src {src}", clip.name));
            clips.push(json!({ "name": clip.name, "src": src, "seconds": seconds }));
        }
        self.close(svc).await;
        let text = format!("The page is closed. Clips:\n{}", lines.join("\n"));
        ToolResponse::ok(json!({ "clips": clips }), text)
    }
}

/// Whether this answer is a question the person still has to answer, and no refusal.
pub(crate) fn waits(answer: &ToolResponse) -> bool {
    answer.data["status"] == "awaiting_approval"
}

/// Of these media files, the ones no video, saved piece or older revision of this video needs.
async fn unused(
    svc: &AgentService,
    project: &str,
    mut ids: Vec<String>,
) -> Result<Vec<String>, AgentError> {
    if ids.is_empty() {
        return Ok(ids);
    }
    let mut used = svc.store().project_media_references().await?;
    used.extend(svc.pieces().media_references()?);
    ids.retain(|id| !used.iter().any(|user| user.media_ids.contains(id)));
    let last = svc.store().get_project_readonly(project).await?;
    // Undo can bring an older revision back, and its clips with it.
    for revision in 1..last.map_or(1, |entry| entry.revision) {
        if ids.is_empty() {
            break;
        }
        if let Some(document) = svc.store().get_project_revision(project, revision).await? {
            let needed = kino_store::media::document_media_ids(&document);
            ids.retain(|id| !needed.contains(id));
        }
    }
    Ok(ids)
}

#[cfg(all(test, unix))]
#[path = "shoot_tests.rs"]
mod tests;
