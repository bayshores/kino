//! Filming a web page or a Mac app (`project {action:"record"}`, steps shoot, look, do, take, sign_in
//! and wrap): kino opens the page in its own browser behind all windows, or the app
//! (shoot_app.rs), tries things with the camera off, then films one clip from a finished list of
//! actions (shoot_take.rs).
//!
//! The person allows each address and each app once per video, and each press of a button that
//! sends, deletes, pays or publishes (shoot_press.rs). There is one shoot at a time. It ends at
//! wrap, when its agent is silent for ten minutes, or when a call is dropped.

use std::collections::HashMap;
use std::net::{IpAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use kino_platform::browser::{AppFound, BrowserHelper, BrowserOpen};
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
use crate::shoot_app::app_to_film;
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
    /// The kino-browser and kino-apps to use instead of the ones next to kino.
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
                "No shoot is open. Start with project {action:\"record\", options:{step:\"shoot\", url, clips:[\"<what it shows>\"]}}, with app instead of url for a Mac app.",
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
            if shoot.page.browser.is_open().await {
                shoot.end_alone(&call.svc).await;
                return answer;
            }
            let helper = match shoot.page.app {
                Some(_) => "kino's helper for Mac apps",
                None => "kino's browser",
            };
            let why = answer
                .as_ref()
                .map_or_else(ToString::to_string, |a| a.text.clone());
            let back = shoot.close(&call.svc).await;
            let back = back.map_or_else(String::new, |back| format!(" {back}"));
            return Err(wrong(format!(
                "{why}\n{helper} closed, and the shoot ended with it.{back} Start again with step shoot."
            )));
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
                shoot.end_alone(svc).await;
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
    let words = format!(
        "kino's browser quit while the person signed in, and the shoot ended with it. Start again with step shoot. {told}"
    );
    tell_agent(svc, &project, words).await;
}

/// Puts words in the agent's inbox, for what happens with no step to answer.
async fn tell_agent(svc: &AgentService, project: &str, words: String) {
    let line = crate::notes::inbox_entry("stop", words);
    let state = svc.agent_state();
    let saved = state.update(project, |state| state.inbox.push(line)).await;
    if let Err(error) = saved {
        eprintln!("kino: the agent was not told how its shoot ended: {error}");
    }
}

type Open = OwnedMutexGuard<Option<Shoot>>;

async fn run(call: &Call, step: Step, open: &mut Open) -> Result<ToolResponse, AgentError> {
    if let Some(shoot) = open.as_ref()
        && let Some(mut no) = call.refused(shoot.page.app.is_some()).await?
    {
        if let Some(shoot) = open.take()
            && let Some(stays) = shoot.close(&call.svc).await
        {
            no.text = format!("{} {stays}", no.text);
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

/// What a shoot films.
pub(crate) enum Films {
    Site { origin: String },
    App(AppFound),
}

/// What the agent wants filmed: the person allowed it, and it is not open yet.
pub(crate) struct Subject {
    /// The helper that opens it.
    pub browser: BrowserHelper,
    /// What the person reads: the site or the app's name.
    pub place: String,
    /// The address, `app:<bundle id>` for an app.
    pub url: String,
    pub films: Films,
}

/// The page at `url`, once the person allowed its site. `Err` holds the answer to give instead.
async fn site_to_film(
    call: &Call,
    options: &Value,
) -> Result<Result<Subject, ToolResponse>, AgentError> {
    if let Some(no) = call.refused(false).await? {
        return Ok(Err(no));
    }
    let url = read_address(options)?;
    if is_kino(&call.svc, &url).await {
        return Err(wrong(
            "That address is kino itself, and a page there could press Allow. Film another address.",
        ));
    }
    let origin = url.origin().ascii_serialization();
    let site = site_of(&origin).to_string();
    let question = ask(
        FILM_SITE,
        format!("filming {site}"),
        Some(vec![format!("site:{origin}")]),
    )
    .with_facts(json!({ "site": site }));
    let after =
        "Nothing is open or filmed yet, also when they allow it: then send this shoot again.";
    let project = Some(call.project.as_str());
    let (svc, caller, input) = (&call.svc, &call.caller, &call.input);
    if let Some(answer) = person_says(svc, caller, question, project, input, after).await? {
        return Ok(Err(answer));
    }
    Ok(Ok(Subject {
        browser: BrowserHelper::new(helper_binary(svc, HelperKind::Browser)?),
        place: site,
        url: url.into(),
        films: Films::Site { origin },
    }))
}

/// shoot {url or app, clips, width?, height?}: asks the person, then opens it. Sent again for the
/// same video it opens another page or app and keeps the clips.
async fn begin(call: &Call, options: &Value, open: &mut Open) -> Result<ToolResponse, AgentError> {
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
    let app = match (&options["app"], &options["url"]) {
        (Value::Null, _) => None,
        (Value::String(app), Value::Null) if !app.trim().is_empty() => Some(app.trim()),
        (_, Value::Null) => {
            return Err(wrong(
                "app is the name of a Mac app, its bundle id or the path of its .app.",
            ));
        }
        _ => {
            return Err(wrong(
                "Give url to film a web page or app to film a Mac app, not both.",
            ));
        }
    };
    let allowed = match app {
        Some(app) => app_to_film(call, app, open.as_ref().map(|shoot| &shoot.page)).await?,
        None => site_to_film(call, options).await?,
    };
    let subject = match allowed {
        Ok(subject) => subject,
        Err(answer) => return Ok(answer),
    };

    let hold = call.svc.shoots().setup.lock().expect("shoot setup").hold;
    let browser = Arc::new(subject.browser);
    let before = open.take();
    let first = before.is_none();
    let (id, mut origins, store, mut clips, stays) = match before {
        Some(old) => {
            let stays = shoot_store::let_go(&call.svc, &old.page.browser).await;
            (old.id, old.origins, old.store, old.clips, stays)
        }
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            (id.clone(), Vec::new(), id, Vec::new(), None)
        }
    };
    let app = match &subject.films {
        Films::Site { origin } => {
            if !origins.contains(origin) {
                origins.push(origin.clone());
            }
            None
        }
        Films::App(_) => Some(subject.place.clone()),
    };
    for name in names {
        find_clip(&mut clips, &name);
    }
    let page = Page {
        browser: browser.clone(),
        window: 0,
        size,
        top: 0.0,
        url: subject.url.clone(),
        app: app.clone(),
        title: String::new(),
        ours: false,
        asked: None,
        shoot: id.clone(),
        items: Vec::new(),
        trail: String::new(),
        known: HashMap::new(),
        hand: (size.0 / 2.0, size.1 * 0.6),
        notes: stays.into_iter().collect(),
    };
    let shoot = Shoot {
        id: id.clone(),
        project: call.project.clone(),
        origins: origins.clone(),
        store: store.clone(),
        page,
        clips,
        hold,
        signs_in: false,
        last_used: Instant::now(),
    };
    if app.is_none() {
        shoot_store::remember(&call.svc, &store)?;
    }
    *call.svc.shoots().browser.lock().expect("shoot browser") = Some(browser.clone());
    call.svc.set_shoot_screen(Some(ShootScreen {
        project: call.project.clone(),
        url: subject.url.clone(),
        app,
        size,
        top: 0.0,
        now: ShootNow::GettingReady,
        wish: None,
        clip: None,
        done: (0, 0),
        seconds: 0,
        held: false,
        nobody_waits: false,
        clips: clips_shown(&shoot.clips),
        doing: format!("Opening {}", subject.place),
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
    let opened = match &subject.films {
        Films::Site { .. } => {
            let request = BrowserOpen {
                store,
                url: subject.url,
                origins,
                width: size.0,
                height: size.1,
            };
            browser.open(&request).await
        }
        Films::App(found) => {
            let keep = shoot_store::moved(&call.svc);
            browser.open_app(found, size.0, size.1, &keep).await
        }
    };
    let answer = match opened {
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
    let page = &mut shoot.page;
    page.window = answer.window.unwrap_or_default();
    page.ours = answer.ours;
    if first {
        tokio::spawn(end_when_silent(call.svc.clone(), id));
    }
    let arrived = page.arrived(&answer);
    // An app's window has the size it could take, or the one the person gave it.
    page.hand = (page.size.0 / 2.0, page.size.1 * 0.6);
    page.show(&call.svc);
    (call.svc).show_shoot(|screen| screen.hand.to = page.hand);
    if let Err(why) = arrived {
        return Err(wrong(format!("{} did not open: {why}.", subject.place)));
    }
    let opened = match &subject.films {
        Films::App(_) if !answer.ours => format!(
            "{} was open already, so this is the person's own window. kino leaves it where it is and open.",
            subject.place
        ),
        Films::App(_) => format!("{} is open, with the camera off.", subject.place),
        Films::Site { .. } => "The page is open, with the camera off.".into(),
    };
    let status = match answer.status {
        Some(status) if status >= 400 => format!(" The site answered with error {status}."),
        _ => String::new(),
    };
    let names: Vec<&str> = shoot.clips.iter().map(|clip| clip.name.as_str()).collect();
    let said = format!(
        "{opened}{status} Clips: {}. Try the way with step do, film each clip with step take, then wrap.",
        names.join("; ")
    );
    shoot.look(call, said).await
}

/// The address of a shoot. Without a scheme a place on this Mac or network is http.
fn read_address(options: &Value) -> Result<Url, AgentError> {
    let text = options["url"].as_str().map(str::trim).unwrap_or_default();
    if text.is_empty() {
        return Err(wrong(
            "shoot needs url, the address to film, for example http://localhost:3000, or app, the name of a Mac app.",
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

pub(crate) fn helper_binary(svc: &AgentService, kind: HelperKind) -> Result<PathBuf, AgentError> {
    let chosen = {
        let setup = svc.shoots().setup.lock().expect("shoot setup");
        setup.helper.clone()
    };
    let found =
        || HelperDiscovery::for_current_process(svc.config().repo_root.clone()).resolve(kind);
    chosen.or_else(found).ok_or_else(|| {
        wrong(format!(
            "The {} helper is missing from this kino; reinstall the app.",
            kind.binary_name()
        ))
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
            shoot.end_alone(svc).await;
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
        page.show(&call.svc);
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
        if let Some(name) = &self.page.app {
            return Err(wrong(format!(
                "sign_in is for web pages, and {name} is a Mac app. Ask the person to sign in to the app themselves, then go on."
            )));
        }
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
        self.page.can(&actions)?;
        self.page.forget_yes(call, &actions).await?;
        match self.page.may_press(call, &actions).await {
            Ok(()) => {}
            Err(End::Asks(mut answer)) => {
                self.page.asks(&answer, &actions);
                if waits(&answer) {
                    answer
                        .text
                        .push_str(" Nothing was done yet: when they allow it, send this do again.");
                }
                return Ok(*answer);
            }
            Err(End::Failed(why)) => return Err(wrong(format!("{why}."))),
            Err(_) => return Err(wrong("kino is busy there. Send this again.")),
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
                self.page.asks(&answer, &actions);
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

    /// Closes the page, forgets its cookies, and deletes the older takes nothing uses. Answers why
    /// an app stays open.
    async fn close(self, svc: &AgentService) -> Option<String> {
        svc.set_shoot_screen(None);
        *svc.shoots().browser.lock().expect("shoot browser") = None;
        let stays = shoot_store::let_go(svc, &self.page.browser).await;
        // A page's store can only go once the page is closed.
        shoot_store::remove_all(svc).await;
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
        stays
    }

    /// Closes with no step to answer. Why an app stays open waits in the agent's inbox.
    async fn end_alone(self, svc: &AgentService) {
        let project = self.project.clone();
        if let Some(stays) = self.close(svc).await {
            tell_agent(svc, &project, format!("The shoot ended. {stays}")).await;
        }
    }

    /// wrap: closes the page or lets go of the app, and lists the clips.
    pub(crate) async fn wrap(mut self, svc: &AgentService) -> ToolResponse {
        // No look told these, for example why the app before this one stays open.
        let notes = std::mem::take(&mut self.page.notes);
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
        let over = match &self.page.app {
            Some(name) => format!("kino is done with {name}."),
            None => "The page is closed.".into(),
        };
        let stays = self.close(svc).await;
        let over = [over].into_iter().chain(notes).chain(stays);
        let over = over.collect::<Vec<_>>().join(" ");
        let text = format!("{over} Clips:\n{}", lines.join("\n"));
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
pub(crate) mod tests;
