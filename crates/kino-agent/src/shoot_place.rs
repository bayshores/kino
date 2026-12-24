//! What a shoot films (shoot.rs): the web address or the Mac app, the person's yes to it, and
//! another address they type themselves.

use std::net::{IpAddr, UdpSocket};
use std::sync::atomic::Ordering;

use kino_platform::HelperKind;
use kino_platform::browser::{AppFound, BrowserHelper};
use kino_store::{ApprovalKindSpec, FILM_SITE, StoreError, read_runtime_file};
use serde_json::{Value, json};
use url::Url;

use crate::AgentService;
use crate::approvals::ask;
use crate::record_ask::person_says;
use crate::shoot::{Shoot, helper_binary, wrong};
use crate::shoot_actions::{Call, origin_of, site_of};
use crate::types::{AgentError, ToolResponse};

/// Where clips are filmed. Clips of another place are filmed again.
#[derive(Clone)]
pub(crate) struct Place {
    /// `site:<origin>`, or `app:<bundle id>:<path>`.
    pub key: String,
    /// What the person reads: the site or the app's name.
    pub name: String,
    /// The question whose yes opens it.
    pub question: ApprovalKindSpec,
}

fn key_of(url: &Url) -> String {
    format!("site:{}", url.origin().ascii_serialization())
}

/// The key of the place at this address, as the person types it.
pub(crate) fn site_key(address: &str) -> Option<String> {
    read_address(address).ok().map(|url| key_of(&url))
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
    pub place: Place,
    /// The address, `app:<bundle id>` for an app.
    pub url: String,
    pub films: Films,
}

impl Place {
    fn of_site(url: &Url) -> Self {
        let key = key_of(url);
        let name = site_of(&key["site:".len()..]).to_string();
        let question = ask(
            FILM_SITE,
            format!("filming {name}"),
            Some(vec![key.clone()]),
        )
        .with_facts(json!({ "site": name }));
        Self {
            key,
            name,
            question,
        }
    }

    /// The question, with what the app shows beside it: the clips to film, and the place that is
    /// open now and closes for this one.
    pub(crate) fn asks(
        &self,
        svc: &AgentService,
        project: &str,
        clips: &[String],
        open: Option<&Shoot>,
    ) -> ApprovalKindSpec {
        let ended;
        let known = match open {
            Some(shoot) => &shoot.clips,
            None => {
                ended = svc.clips_from_before(project, self);
                &ended
            }
        };
        let mut names: Vec<&str> = known.iter().map(|clip| clip.name.as_str()).collect();
        for name in clips {
            if !names.contains(&name.as_str()) {
                names.push(name);
            }
        }
        let mut question = self.question.clone();
        let facts = question.spec.get_or_insert_with(|| json!({}));
        facts["clips"] = json!(names);
        if let Some(shoot) = open.filter(|shoot| shoot.place.key != self.key) {
            facts["instead"] = json!(shoot.place.name);
        }
        question
    }
}

/// The page at `url`, once the person allowed its site. `Err` holds the answer to give instead.
pub(crate) async fn site_to_film(
    call: &Call,
    options: &Value,
    clips: &[String],
    open: Option<&Shoot>,
) -> Result<Result<Subject, ToolResponse>, AgentError> {
    if let Some(no) = call.refused(false).await? {
        return Ok(Err(no));
    }
    let (svc, caller, input) = (&call.svc, &call.caller, &call.input);
    let url = read_address(options["url"].as_str().unwrap_or_default())?;
    // Before the person is asked: where nothing can film, there is nothing to allow.
    let browser = BrowserHelper::new(helper_binary(svc, HelperKind::Browser)?);
    let place = site_at(svc, &url).await?;
    let question = place.asks(svc, &call.project, clips, open);
    let after =
        "Nothing is open or filmed yet, also when they allow it: then send this shoot again.";
    let project = Some(call.project.as_str());
    if let Some(answer) = person_says(svc, caller, question, project, input, after).await? {
        return Ok(Err(answer));
    }
    Ok(Ok(Subject {
        browser,
        place,
        films: Films::Site {
            origin: url.origin().ascii_serialization(),
        },
        url: url.into(),
    }))
}

/// The address of a shoot. Without a scheme a place on this Mac or network is http.
fn read_address(text: &str) -> Result<Url, AgentError> {
    let text = text.trim();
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

/// The site of this address. kino's own is refused.
async fn site_at(svc: &AgentService, url: &Url) -> Result<Place, AgentError> {
    if is_kino(svc, url).await {
        return Err(wrong(
            "That address is kino itself, and a page there could press Allow. Film another address.",
        ));
    }
    Ok(Place::of_site(url))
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

/// Only the words of an error: a button of the app shows it to the person.
pub(crate) fn for_person(error: AgentError) -> AgentError {
    match error {
        AgentError::InvalidInput(words)
        | AgentError::Store(StoreError::Coded { message: words, .. }) => {
            AgentError::Internal(words)
        }
        other => other,
    }
}

impl AgentService {
    /// The person typed another address in the app: their yes for that site is saved. Gives the
    /// full address. Only the app's window calls this, never a tool.
    pub async fn film_other_site(&self, project: &str, typed: &str) -> Result<String, AgentError> {
        if typed.trim().is_empty() {
            return Err(AgentError::Internal(
                "Type the address to film, for example localhost:3000.".into(),
            ));
        }
        let url = read_address(typed).map_err(|_| {
            AgentError::Internal("That is no web address. Try one like localhost:3000.".into())
        })?;
        let place = site_at(self, &url).await.map_err(for_person)?;
        self.person_films(project, place.question).await?;
        Ok(url.into())
    }

    /// Saves what the person asked for in the app as their yes, and shows it like any answer.
    pub(crate) async fn person_films(
        &self,
        project: &str,
        film: ApprovalKindSpec,
    ) -> Result<(), AgentError> {
        self.shoots().used_now();
        let saved = self.dashboard_state().film_by_person(project, film).await;
        let yes = saved.map_err(|error| for_person(error.into()))?;
        let event = json!({ "type": "approval_allowed", "projectId": project, "approval": yes });
        crate::notes::emit_project_event(self, project, event).await;
        Ok(())
    }
}
