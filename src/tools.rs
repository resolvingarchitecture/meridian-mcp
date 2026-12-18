//! The MCP tool surface (`ADR-AppArch-25`): `meridian_next`, `meridian_submit`,
//! `meridian_evaluate`, `meridian_model`. Each forwards to the backend.

use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use reqwest::Method;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

use crate::backend::{Backend, Reply};
use crate::session::Session;

pub struct MeridianTools {
    backend: Arc<Backend>,
    session: Arc<Session>,
    /// The projects worked on, whose reviews the background sync keeps in the repository's `reviews/` folder.
    sync_targets: Arc<crate::review_sync::Targets>,
    /// The passphrases the operating system's keychain remembers, so reviews can be fetched after a restart.
    passphrases: crate::secrets::Passphrases,
    store: crate::store::Store,
    /// The context the user chose for each working folder.
    contexts: crate::contexts::Choices,
    /// Why the credential store could not be read at startup, shown by `vitruvai_setup` so it is not silent.
    store_warning: Option<String>,
}

/// What kind of finding an observation is.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ObservationKind {
    Repository,
    Module,
    Dependency,
    EntryPoint,
    Build,
    Deployment,
    Api,
    DataStore,
    Document,
    Diagram,
    /// A source, test, configuration or build file sent as evidence of what is built, so a review can
    /// compare the code with the design. Give its `path` and its `content`. It is stored encrypted under
    /// the project passphrase; sending the same path again replaces the earlier copy.
    Source,
}

/// A structured finding about the project, found by looking at it locally.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Observation {
    /// Optional. If you leave it out, a stable one is made from the kind and path, so sending the
    /// same finding again does not duplicate it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// What kind of finding this is. Use the field name `kind`.
    #[serde(alias = "type")]
    pub kind: ObservationKind,
    /// Repository-relative path, when the finding has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// A short description of the finding, at most 2000 characters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Small scalar values and counts, at most 32 keys.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attributes: Option<serde_json::Map<String, Value>>,
    /// A hash of the underlying content, so unchanged findings can be recognized.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    /// For `DOCUMENT`, `DIAGRAM` and `SOURCE`: the text of the file (an ADR, a design doc, diagram source,
    /// or a source file sent as evidence), up to 256 KiB.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

/// An answer to a question that `meridian_next` returned.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    /// The `questionId` of the question you are answering, for example `q-RISK-1`.
    pub question_id: String,
    /// The answer. Follow the question's `answerExample` and `answerFormat`: an object like the
    /// example, a list of such objects, or, when `answerFormat` says so, a plain string.
    pub value: Value,
}

/// The kind of architecture fact being submitted.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FactCategory {
    Scope,
    BusinessGoal,
    Stakeholder,
    Concern,
    QualityAttribute,
    Constraint,
    Component,
    Relationship,
    Decision,
    Risk,
    Standard,
}

/// Where a fact came from.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FactSource {
    CodeScan,
    UserAnswer,
    ImportedDocument,
}

/// An architecture fact to record. It enters the model directly.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Fact {
    /// The kind of fact.
    pub category: FactCategory,
    /// The fact itself, as an object shaped like the `answerExample` Meridian gives for that category.
    pub data: serde_json::Map<String, Value>,
    /// Where it came from. Defaults to `USER_ANSWER`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<FactSource>,
    /// How sure you are, 0 to 1. Kept as a note; Meridian assigns its own confidence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_confidence: Option<f64>,
    /// IDs of the observations this fact came from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observation_ids: Option<Vec<String>>,
    /// The `questionId` this answers, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct NextParams {
    /// The context to use. Leave it out: the context the user chose for this folder is used. Naming another one is refused;
    /// the user switches with `meridian_contexts` (`select`).
    #[serde(alias = "project")]
    pub context: Option<String>,
    /// Findings about the project: paths, counts, short summaries, and the text of architecture documents.
    #[serde(default)]
    pub observations: Vec<Observation>,
    /// Answers to questions from an earlier call. They enter the model directly.
    #[serde(default)]
    pub answers: Vec<Answer>,
    /// The user's Architecture Passphrase. Ask the user if you do not have it.
    pub passphrase: Option<String>,
    /// The folder of the repository this project is, if it is not the connector's working directory. Reviews run
    /// elsewhere (in the web app, say) are saved in that repository's `reviews/` folder.
    pub repo_path: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SubmitParams {
    /// See `meridian_next`: normally left out.
    #[serde(alias = "project")]
    pub context: Option<String>,
    /// Facts to record. They enter the Architecture Model directly; there is no approval step.
    pub facts: Vec<Fact>,
    /// Model version from a previous read; the write fails if the model has moved on.
    pub if_match: Option<u64>,
    pub passphrase: Option<String>,
    /// The folder of the repository this project is, if it is not the connector's working directory.
    pub repo_path: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct HumanReviewParams {
    /// What to do: `quote` (price a review; nothing is held or charged), `list` (the user's requests), `get` (one request),
    /// `confirm` (the user accepts the quote and the consent text; the credits are locked), `cancel` (before delivery; locked
    /// credits go back), or `result` (the reviewer's verdict and changes, once delivered).
    pub action: String,
    /// `quote` only: `manual` (a human architect reviews an automated full review the user already has) or `full_service`
    /// (the architect does the whole review, including interviewing the user over video).
    pub kind: Option<String>,
    /// `quote` only: `standard` (10 business days, the default) or `priority` (5 business days, twice the price).
    pub turnaround: Option<String>,
    /// `quote` for a `manual` review only: the `evaluationId` of the full review the architect should review. It is in the result
    /// of `meridian_evaluate` and in the saved report's header.
    pub evaluation_id: Option<String>,
    /// `get`, `confirm`, `cancel` and `result`: the `requestId` a quote returned.
    pub request_id: Option<String>,
    /// `confirm` only: `true` only after you showed the user the quote's `consent` text, word for word, and they agreed to it.
    /// It lets Resolving Architecture's reviewer read a snapshot of the project's model, documents and report. Never send it
    /// for them, and never send it without showing the text.
    pub consent: Option<bool>,
    /// See `meridian_next`: normally left out.
    #[serde(alias = "project")]
    pub context: Option<String>,
    /// The user's Architecture Passphrase: needed for `quote`, `confirm` and `result`. Ask the user if you do not have it.
    pub passphrase: Option<String>,
    /// The folder of the repository this project is, if it is not the connector's working directory.
    pub repo_path: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct EvaluateParams {
    /// See `meridian_next`: normally left out.
    #[serde(alias = "project")]
    pub context: Option<String>,
    /// Service to run: `review_full` (the whole project), `review_intermediate` (the changes since the last review, compared with the
    /// architecture and the last full review), or `extract_design` (read the design documents in `design_folder` and record the
    /// components they define, for the user to approve). Other services are not available through the MCP yet.
    pub service: String,
    /// `extract_design` only: the folder that holds the design documents (Markdown, AsciiDoc, reStructuredText, plain text, PlantUML,
    /// Mermaid), absolute or relative to `repo_path`. Ask the user where it is; never guess. The text is sent for the one call and is
    /// not stored. Call with `quote_only` first: the price follows the size of the documents.
    pub design_folder: Option<String>,
    /// `review_intermediate` only: the git ref (branch, tag, or commit) to review all changes since, committed or
    /// not. When omitted, the uncommitted changes are reviewed, or the last commit when there are none.
    pub base: Option<String>,
    /// `review_intermediate` only: a few words saying what the change is for. Defaults to the last commit's subject
    /// when the last commit is the change.
    pub change_summary: Option<String>,
    /// Bring the project's stored source evidence up to date with the files on disk before the review: send the files
    /// Meridian already holds that have changed, and drop the ones that are gone. Defaults to true for `review_full`
    /// and false for `review_intermediate`, which updates the evidence from the change it just reviewed (it also
    /// reconciles by itself when history was rewritten).
    pub sync_evidence: Option<bool>,
    /// `review_full` only, when Meridian holds no source evidence for the project yet: `true` to send the repository's
    /// source, test and build files first so the review checks the implementation against the design, `false` for a
    /// design-only review. When this is left out and nothing is held, no review runs: the result asks which one is wanted,
    /// and you must ask the user and call again with their answer. Never choose for them: sending source is their decision.
    pub include_source: Option<bool>,
    /// Directory to save a finished review's markdown report in, used as given. When omitted it is chosen for you:
    /// the `reviews/` folder of the git repository around `repo_path`, or, when `repo_path` holds several
    /// repositories, of its architecture, design, or admin folder, else the `reviews/` folder of `repo_path`; inside
    /// it, `full/` for a full review and `intermediate/` for an intermediate review.
    pub save_to: Option<String>,
    /// Repository root, used to read the project's version and to build the suggested location.
    /// Defaults to the server's working directory.
    pub repo_path: Option<String>,
    /// The project's version at the time of the review, recorded in the report. Detected from
    /// pom.xml, package.json, Cargo.toml, or pyproject.toml when omitted; pass it when the project
    /// has none of those.
    pub version: Option<String>,
    /// When true, return what the review would cost in credits without running it or spending anything. A review is
    /// priced from the size of the project's model and the evidence submitted, so ask before running one and tell the
    /// user the price when it is more than they expect.
    pub quote_only: Option<bool>,
    pub passphrase: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ModelParams {
    /// See `meridian_next`: normally left out.
    #[serde(alias = "project")]
    pub context: Option<String>,
    pub passphrase: Option<String>,
    /// The folder of the repository this project is, if it is not the connector's working directory.
    pub repo_path: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ContextsParams {
    /// `list` (default) shows the contexts you can use and which one this folder uses; `select` makes one the folder's
    /// context (and remembers it); `create` makes a new one and selects it.
    pub action: Option<String>,
    /// For `select`: the ID of the context the user chose from the list.
    #[serde(alias = "project")]
    pub context: Option<String>,
    /// Context name (required for `create`).
    pub name: Option<String>,
    /// Optional description for `create`.
    pub description: Option<String>,
    /// For `create`: the Architecture Passphrase to set for the new context. It cannot be recovered
    /// if lost, so ask the user to choose one (at least 8 characters).
    pub passphrase: Option<String>,
    /// Required (true) for `select` and `create`: the user made this choice. Never set it for them: show them the list and ask.
    pub chosen_by_user: Option<bool>,
    /// The folder of the repository the context is for, if it is not the connector's working directory.
    pub repo_path: Option<String>,
}

impl MeridianTools {
    /// Starts with whatever the credential store holds for this backend: its API key if there is no key in the
    /// environment, else the claim secret of a pay-first sign-up still waiting for its payment.
    pub fn new(backend: Backend, store: crate::store::Store) -> Self {
        let session = Session::default();
        let mut store_warning = None;
        if !backend.has_api_key() {
            match store.load() {
                Ok(account) => {
                    if let Some(key) = account.api_key {
                        backend.set_api_key(key);
                    } else if let Some(signup) = account.signup {
                        session.set_signup(signup.id, signup.claim_secret);
                    }
                }
                Err(e) => store_warning = Some(e),
            }
        }
        let api_url = backend.api_url().to_owned();
        let (backend, session) = (Arc::new(backend), Arc::new(session));
        let passphrases = crate::secrets::Passphrases::os(&api_url);
        let sync_targets = Arc::new(crate::review_sync::Targets::open(&api_url));
        if crate::review_sync::enabled() {
            crate::review_sync::spawn(
                backend.clone(),
                session.clone(),
                passphrases.clone(),
                sync_targets.clone(),
                Arc::new(crate::review_sync::Ledger::open()),
            );
        }
        Self { backend, session, sync_targets, passphrases, store, contexts: crate::contexts::Choices::open(), store_warning }
    }

    /// The context a call works on: the one the user chose for this working folder. Refuses when none is chosen, or when the
    /// call names a different one (switching is the user's choice, through `meridian_contexts`).
    fn context_for(&self, given: Option<&str>, repo_path: Option<&str>) -> Result<String, String> {
        let root = repo_root(repo_path)?;
        crate::contexts::resolve(self.contexts.get(&root).as_ref(), given)
    }

    /// The backend accepted `passphrase` for `project`: note it for this run, and in the keychain for the next.
    async fn confirmed(&self, project: &str, passphrase: &str) {
        self.session.confirm(project, passphrase);
        self.passphrases.remember(project, passphrase).await;
    }

    /// Notes the project being worked on, so reviews run elsewhere reach the repository's `reviews/` folder. A
    /// `repo_path` the caller gave wins over the working directory.
    fn watch(&self, project: &str, repo_path: Option<&str>) {
        if let Ok(root) = repo_root(repo_path) {
            self.sync_targets.watch(project, root, repo_path.is_some());
        }
    }

    async fn forward(
        &self,
        method: Method,
        path: String,
        body: Option<Value>,
        passphrase: Option<String>,
        idempotent: bool,
        if_match: Option<u64>,
    ) -> Result<CallToolResult, McpError> {
        let held = self.session.resolve(passphrase);
        let text = match self
            .backend
            .call(method, &path, body, held.as_deref(), idempotent, if_match)
            .await
        {
            Reply::Ok(v) => {
                if let (Some(project), Some(pass)) = (project_of(&path), held.as_deref()) {
                    self.confirmed(project, pass).await;
                }
                return Ok(CallToolResult::success(vec![ContentBlock::text(v.to_string())]));
            }
            Reply::PassphraseRequired | Reply::PassphraseIncorrect => {
                let wrong = held.is_some();
                self.session.clear();
                json!({
                    "error": if wrong { "passphrase_incorrect" } else { "passphrase_required" },
                    "instruction": "Ask the user for their Architecture Passphrase, then call \
                        this tool again with it in the `passphrase` field."
                })
                .to_string()
            }
            Reply::Failed(msg) => msg,
        };
        Ok(CallToolResult::error(vec![ContentBlock::text(text)]))
    }
}

impl MeridianTools {
    fn finish(&self, reply: Reply, had_passphrase: bool) -> Result<CallToolResult, McpError> {
        let text = match reply {
            Reply::Ok(v) => return Ok(CallToolResult::success(vec![ContentBlock::text(v.to_string())])),
            Reply::PassphraseRequired | Reply::PassphraseIncorrect => {
                self.session.clear();
                json!({
                    "error": if had_passphrase { "passphrase_incorrect" } else { "passphrase_required" },
                    "instruction": "Ask the user for their Architecture Passphrase, then call \
                        this tool again with it in the `passphrase` field."
                })
                .to_string()
            }
            Reply::Failed(msg) => msg,
        };
        Ok(CallToolResult::error(vec![ContentBlock::text(text)]))
    }
}


#[tool_router]
impl MeridianTools {
    #[tool(description = "Meridian works on one context (a project's architecture) at a time, and nothing else runs until the \
        user has chosen one. Call this first with action `list` (the default): it returns the contexts the user can use and \
        which one this folder uses. SHOW THE LIST TO THE USER and ask which to use or whether to create a new one; never choose \
        for them. Then call it with action `select` and the `context` ID, or `create` with a `name` and a passphrase the user \
        chooses, each with `chosen_by_user: true`. The choice is remembered for this folder, so the next session continues \
        there; to change it, list and select again.")]
    async fn meridian_contexts(&self, p: Parameters<ContextsParams>) -> Result<CallToolResult, McpError> {
        let p = p.0;
        let fail = |e: String| Ok(CallToolResult::error(vec![ContentBlock::text(e)]));
        let root = match repo_root(p.repo_path.as_deref()) {
            Ok(root) => root,
            Err(e) => return fail(e),
        };
        let held = self.session.resolve(p.passphrase.clone());
        match p.action.as_deref().unwrap_or("list").to_ascii_lowercase().as_str() {
            "list" => match self.backend.call(Method::GET, "/projects", None, None, false, None).await {
                Reply::Ok(v) => {
                    let chosen = self.contexts.get(&root);
                    let out = json!({
                        "contexts": v,
                        "selectedForThisFolder": chosen,
                        "instruction": "Show this list to the user and ask which context to use or whether to create a new one. \
                            Do not choose for them. A context already selected for this folder is used until they choose another.",
                    });
                    self.finish(Reply::Ok(out), false)
                }
                other => self.finish(other, false),
            },
            "select" => {
                if p.chosen_by_user != Some(true) {
                    return fail("Show the user the list and ask which context to use; call again with `chosen_by_user: true` once they have chosen.".into());
                }
                let Some(id) = p.context.as_deref().map(str::trim).filter(|c| !c.is_empty()) else {
                    return fail("`context` is required to select: the ID of the context the user chose from the list.".into());
                };
                match self.backend.call(Method::GET, "/projects", None, None, false, None).await {
                    Reply::Ok(v) => {
                        let Some((_, name)) = crate::contexts::entries(&v).into_iter().find(|(known, _)| known == id) else {
                            return fail(format!("`{id}` is not one of the user's contexts. Call `list` and use an ID from it."));
                        };
                        let chosen = crate::contexts::Chosen { id: id.to_owned(), name };
                        if let Err(e) = self.contexts.set(&root, chosen.clone()) {
                            return fail(e);
                        }
                        self.finish(Reply::Ok(json!({ "selected": chosen, "folder": root.display().to_string() })), false)
                    }
                    other => self.finish(other, false),
                }
            }
            "create" => {
                if p.chosen_by_user != Some(true) {
                    return fail("Ask the user whether to create a new context and what to call it; call again with `chosen_by_user: true` once they have said so.".into());
                }
                let Some(name) = p.name.clone().filter(|n| !n.trim().is_empty()) else {
                    return fail("`name` is required to create a context.".into());
                };
                let reply = self
                    .backend
                    .call(
                        Method::POST,
                        "/projects",
                        Some(json!({ "name": name, "description": p.description })),
                        held.as_deref(),
                        false,
                        None,
                    )
                    .await;
                if let Reply::Ok(v) = &reply {
                    if let Some(id) = v.get("projectId").and_then(Value::as_str) {
                        let chosen = crate::contexts::Chosen { id: id.to_owned(), name: Some(name) };
                        if let Err(e) = self.contexts.set(&root, chosen.clone()) {
                            return fail(e);
                        }
                        let mut out = v.clone();
                        out["selected"] = json!(chosen);
                        return self.finish(Reply::Ok(out), held.is_some());
                    }
                }
                self.finish(reply, held.is_some())
            }
            other => fail(format!("Unknown action `{other}`. Use `list`, `select` or `create`.")),
        }
    }

    #[tool(description = "Get a person started with Meridian from nothing. Fully automatic, no email or captcha: \
        `signup_with_bitcoin` (N credits) returns a Bitcoin address and amount for the user to pay from their own \
        wallet, and `signup_status` then waits for the payment and, once it confirms, collects the API key and starts \
        using it. Or, with an email: action `create_account` signs them up \
        (email, password, optional username; Meridian emails a verification link they must open); `request_api_key` \
        signs in once and issues an API key, which this server then uses for the other tools (the key is shown \
        only once: tell the user to keep it); `buy_credits` starts a Bitcoin purchase of N credits and returns the \
        address and amount for the user to pay from their own wallet; `purchase_status` checks it (PAID when \
        confirmed). Ask the user to choose and supply the password; it is never stored. Needs no API key for the \
        first two actions. Creating an account needs the user to accept the service disclaimer: the first \
        `create_account` or `signup_with_bitcoin` returns `terms_acceptance_required` with the text and version; \
        show the text to the user word for word and repeat the call with `accept_terms` set to the version only \
        after they explicitly agree. An existing account that must accept a new version uses action `accept_terms`.")]
    async fn vitruvai_setup(&self, p: Parameters<crate::setup::SetupParams>) -> Result<CallToolResult, McpError> {
        let outcome = crate::setup::run(&self.backend, &self.session, &self.store, p.0).await;
        let text = match outcome {
            Ok(mut v) => {
                if let Some(w) = &self.store_warning {
                    v["storageWarning"] = json!(w);
                }
                return Ok(CallToolResult::success(vec![ContentBlock::text(v.to_string())]));
            }
            Err(m) => match &self.store_warning {
                Some(w) => format!("{m} (Credential store: {w})"),
                None => m,
            },
        };
        Ok(CallToolResult::error(vec![ContentBlock::text(text)]))
    }

    #[tool(description = "Show the signed-in account: the user's name, how many credits they can spend, how many are locked while a human review is under way (taken when it is delivered, returned if it is cancelled), and what one run of \
        each service costs (and whether they can afford it), how many reviews they have run, and how many projects \
        they have. Takes no arguments and needs no passphrase. Call it before `meridian_evaluate` to check the user \
        has enough credits.")]
    async fn meridian_account(&self) -> Result<CallToolResult, McpError> {
        self.forward(Method::GET, "/account".into(), None, None, false, None).await
    }

    #[tool(description = "Ask a human architect to review a project, paid in credits. `manual`: the architect reviews an \
        automated full review the user already has, can amend its findings and adds a verdict; the automated report stays \
        unchanged. `full_service`: the architect does the whole review, including interviewing the user over video. \
        Flow: `quote` first (free; the price follows the size of what Meridian holds, and the answer shows how it was worked \
        out and the consent text); tell the user the price and what they get; if they want it, show them the `consent` text \
        word for word and ask them to accept it; only then `confirm` with `consent: true`. Confirming locks the credits \
        (they show as locked in `vitruvai_account`); they are taken when the review is delivered and returned if the user \
        cancels or the deadline is missed. `get` and `list` show progress; when the status is DELIVERED, `result` returns the \
        reviewer's verdict and changes. Human review does not run automatically, and nothing is charged until the user \
        confirms.")]
    async fn meridian_human_review(&self, p: Parameters<HumanReviewParams>) -> Result<CallToolResult, McpError> {
        let p = p.0;
        let fail = |e: String| Ok(CallToolResult::error(vec![ContentBlock::text(e)]));
        let id = |p: &HumanReviewParams| -> Result<String, String> {
            let id = p.request_id.clone().unwrap_or_default();
            if !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                Ok(id)
            } else {
                Err("`request_id` is needed: the `requestId` a quote returned.".to_string())
            }
        };
        match p.action.as_str() {
            "quote" => {
                let Some(kind) = p.kind.clone() else {
                    return fail("`kind` is needed: `manual` or `full_service`.".into());
                };
                let project = match self.context_for(p.context.as_deref(), p.repo_path.as_deref()) {
                    Ok(id) => id,
                    Err(e) => return fail(e),
                };
                self.watch(&project, p.repo_path.as_deref());
                self.forward(
                    Method::POST,
                    format!("/projects/{project}/human-reviews/quote"),
                    Some(json!({ "kind": kind, "turnaround": p.turnaround, "evaluationId": p.evaluation_id })),
                    p.passphrase,
                    false,
                    None,
                )
                .await
            }
            "list" => self.forward(Method::GET, "/human-reviews".into(), None, None, false, None).await,
            "get" => match id(&p) {
                Ok(id) => self.forward(Method::GET, format!("/human-reviews/{id}"), None, None, false, None).await,
                Err(e) => fail(e),
            },
            "confirm" => match id(&p) {
                Ok(id) => {
                    self.forward(
                        Method::POST,
                        format!("/human-reviews/{id}/confirm"),
                        Some(json!({ "consent": p.consent })),
                        p.passphrase,
                        true,
                        None,
                    )
                    .await
                }
                Err(e) => fail(e),
            },
            "cancel" => match id(&p) {
                Ok(id) => self.forward(Method::POST, format!("/human-reviews/{id}/cancel"), Some(json!({})), None, true, None).await,
                Err(e) => fail(e),
            },
            "result" => match id(&p) {
                Ok(id) => self.forward(Method::GET, format!("/human-reviews/{id}/result"), None, p.passphrase, false, None).await,
                Err(e) => fail(e),
            },
            other => fail(format!("Unknown action `{other}`. Use `quote`, `list`, `get`, `confirm`, `cancel` or `result`.")),
        }
    }

    #[tool(description = "Submit observations (and answers to earlier questions) about the project \
        and get back the current phase, the gaps in the architecture, and the next questions. Every \
        question carries an `answerExample` and an `answerFormat`: answer in that shape. Call \
        repeatedly until `done` is true.")]
    async fn meridian_next(&self, p: Parameters<NextParams>) -> Result<CallToolResult, McpError> {
        let p = p.0;
        let project = match self.context_for(p.context.as_deref(), p.repo_path.as_deref()) {
            Ok(id) => id,
            Err(e) => return Ok(CallToolResult::error(vec![ContentBlock::text(e)])),
        };
        self.watch(&project, p.repo_path.as_deref());
        let idempotent = !p.answers.is_empty();
        self.forward(
            Method::POST,
            format!("/projects/{}/next", project),
            Some(json!({ "observations": p.observations, "answers": p.answers })),
            p.passphrase,
            idempotent,
            None,
        )
        .await
    }

    #[tool(description = "Submit facts (with source and confidence). They enter the Architecture \
        Model directly; there is no approval step.")]
    async fn meridian_submit(&self, p: Parameters<SubmitParams>) -> Result<CallToolResult, McpError> {
        let p = p.0;
        let project = match self.context_for(p.context.as_deref(), p.repo_path.as_deref()) {
            Ok(id) => id,
            Err(e) => return Ok(CallToolResult::error(vec![ContentBlock::text(e)])),
        };
        self.watch(&project, p.repo_path.as_deref());
        self.forward(
            Method::POST,
            format!("/projects/{}/submit", project),
            Some(json!({ "facts": p.facts })),
            p.passphrase,
            true,
            p.if_match,
        )
        .await
    }

    #[tool(description = "Run a Meridian review against the project: `review_full` for the whole project, or \
        `review_intermediate` for the changes since the last review (the git diff since `base`, else since the last revision Meridian reviewed, \
        else the uncommitted changes, else the last commit), checked for architectural drift against the model and the last \
        full review; run a full review first. `extract_design` reads the design documents in `design_folder` and records the \
        components they define as discovered, for the user to approve (it is priced from their size: use `quote_only` first). The diff is not stored; after the review the files it touched replace the \
        stored source evidence (deleted ones are removed), so the next change starts from where this one ended. \
        Waits for the result. A finished review comes back as a markdown \
        `report`, and is saved straight away: in `save_to` if given, otherwise in the `reviews/` \
        folder of the git repository it belongs in (or of an architecture, design, or admin folder when \
        the work spans several repositories), otherwise in the `reviews/` folder of `repo_path`; inside it, a full \
        review goes in `full/` and an intermediate review in `intermediate/`. The saved \
        file records the project's version at the time of the review; `savedTo` says where it went. A review is priced from the \
        size of the project, so call it first with `quote_only` to see the price and whether the user can afford \
        it (an intermediate review is priced from the size of the changes); credits are charged only if the review completes. A full review returns `score` (the alignment to push toward 100) and `progress` (tasks done, new and open since the last full review), and its report lists the tasks as checkboxes under each scorecard area. A full review of a project that holds no source asks first whether the user wants a design-only review or one that also sends the repository's source to check the implementation: ask the user, then pass `include_source`.")]
    async fn meridian_evaluate(
        &self,
        p: Parameters<EvaluateParams>,
    ) -> Result<CallToolResult, McpError> {
        let p = p.0;
        let project = match self.context_for(p.context.as_deref(), p.repo_path.as_deref()) {
            Ok(id) => id,
            Err(e) => return Ok(CallToolResult::error(vec![ContentBlock::text(e)])),
        };
        self.watch(&project, p.repo_path.as_deref());
        let held = self.session.resolve(p.passphrase.clone());
        let intermediate = is_intermediate(&p.service);
        let extract = is_extract_design(&p.service);
        let service = if intermediate {
            "REVIEW_INTERMEDIATE".to_string()
        } else if extract {
            "EXTRACT_DESIGN".to_string()
        } else {
            p.service.clone()
        };
        let quote_only = p.quote_only.unwrap_or(false);
        let fail = |e: String| Ok(CallToolResult::error(vec![ContentBlock::text(e)]));

        // Source evidence is only touched for a real review, never for a quote or a design extraction.
        let sync_flag = !quote_only && !extract && p.sync_evidence.unwrap_or(!intermediate);
        let mut sync_report: Vec<Value> = Vec::new();
        let mut stored: Option<crate::change::StoredEvidence> = None;
        let root = if intermediate || sync_flag {
            match repo_root(p.repo_path.as_deref()) {
                Ok(root) => Some(root),
                Err(e) => return fail(e),
            }
        } else {
            None
        };
        if intermediate || sync_flag {
            match self.fetch_evidence(&project, held.as_deref()).await {
                Ok(e) => stored = Some(e),
                Err(reply) => return self.finish(reply, held.is_some()),
            }
        }

        // A full review of a project that holds no source evidence: the user chooses between a design-only review and one
        // that also checks the implementation. Nothing is sent and nothing is charged until they have.
        if sync_flag && !intermediate && stored.as_ref().is_some_and(|e| e.files.is_empty()) {
            let root = root.as_ref().expect("a root is resolved for a full review that syncs evidence");
            match p.include_source {
                None => {
                    let preview = match crate::change::collect_source(root) {
                        Ok(set) => json!({ "files": set.files.len(), "kib": set.bytes / 1024, "leftOut": set.left_out }),
                        Err(e) => json!({ "error": e }),
                    };
                    let reply = json!({
                        "status": "CHOICE_REQUIRED",
                        "question": "Meridian holds no source for this project. Should the review cover the design only, or also send the repository's source so the implementation is checked against the design?",
                        "options": [
                            { "includeSource": false, "label": "Design only",
                              "note": "Reviews the architecture model and the documents already sent. The implementation is not assessed." },
                            { "includeSource": true, "label": "Design and implementation",
                              "note": "Sends the repository's source, test and build files (respecting .gitignore; no build output, dependencies, lock files or binaries), stored encrypted under the project's passphrase, and checks the code against the design. Costs more.",
                              "wouldSend": preview }
                        ],
                        "instruction": "Ask the user which they want, then call meridian_evaluate again with include_source set to their answer. Do not choose for them. Use quote_only to show the price first if they ask."
                    });
                    return Ok(CallToolResult::success(vec![ContentBlock::text(reply.to_string())]));
                }
                Some(true) => match crate::change::collect_source(root) {
                    Ok(set) => {
                        let mut r = self
                            .push_evidence(&project, held.as_deref(), set.files, Vec::new(), Some(set.revision), "before the review (source sent at the user's choice)")
                            .await;
                        r["leftOut"] = json!(set.left_out);
                        sync_report.push(r);
                    }
                    Err(e) => return fail(e),
                },
                Some(false) => sync_report.push(json!({ "when": "before the review", "note": "design only, at the user's choice; no source was sent" })),
            }
        }

        // Reconcile what Meridian holds with the files on disk first, when asked (a full review's default).
        if sync_flag && !intermediate && stored.as_ref().is_some_and(|e| !e.files.is_empty()) {
            if let (Some(root), Some(evidence)) = (&root, &stored) {
                match crate::change::reconcile(root, evidence) {
                    Ok(r) => sync_report.push(
                        self.push_evidence(&project, held.as_deref(), r.files, r.removed, Some(r.revision), "before the review").await,
                    ),
                    Err(e) => sync_report.push(json!({ "when": "before the review", "error": e })),
                }
            }
        }

        let mut change: Option<crate::change::Change> = None;
        let mut design_left_out: Vec<String> = Vec::new();
        let body = if intermediate {
            // An intermediate review is priced from the change, so a quote needs it too. The diff is read from the local
            // repository here and sent for the one review; it is not stored.
            let root = root.as_ref().expect("a root is resolved for an intermediate review");
            let evidence_revision = stored.as_ref().and_then(|e| e.revision.clone());
            match crate::change::collect(root, p.base.as_deref(), evidence_revision.as_deref()) {
                Ok(c) => {
                    if c.base_missing && !quote_only {
                        // History was rewritten: make the evidence match the files as they are, then review what is left.
                        if let Some(evidence) = &stored {
                            match crate::change::reconcile(root, evidence) {
                                Ok(r) => sync_report.push(
                                    self.push_evidence(&project, held.as_deref(), r.files, r.removed, Some(r.revision), "history was rewritten").await,
                                ),
                                Err(e) => sync_report.push(json!({ "when": "history was rewritten", "error": e })),
                            }
                        }
                    }
                    let summary = p.change_summary.clone().or_else(|| c.summary.clone());
                    let mut options = json!({
                        "changes": c.diff,
                        "changeSummary": summary,
                        "revision": c.revision,
                        "baseRevision": c.base_revision,
                    });
                    if quote_only {
                        options["quoteOnly"] = json!(true);
                    }
                    change = Some(c);
                    json!({ "service": service, "options": options })
                }
                Err(e) => return fail(e),
            }
        } else if extract {
            // The design documents are read from the folder the user named and sent for this call only.
            let Some(folder) = p.design_folder.as_deref().filter(|f| !f.trim().is_empty()) else {
                return fail("design_folder is required for extract_design: the folder that holds the design documents. Ask the user where it is.".to_string());
            };
            let folder = {
                let given = std::path::PathBuf::from(folder);
                if given.is_absolute() {
                    given
                } else {
                    match repo_root(p.repo_path.as_deref()) {
                        Ok(root) => root.join(given),
                        Err(e) => return fail(e),
                    }
                }
            };
            match crate::design_docs::collect(&folder) {
                Ok(found) => {
                    design_left_out = found.left_out;
                    let mut options = json!({ "documents": found.documents });
                    if quote_only {
                        options["quoteOnly"] = json!(true);
                    }
                    json!({ "service": service, "options": options })
                }
                Err(e) => return fail(e),
            }
        } else if quote_only {
            json!({ "service": service, "options": { "quoteOnly": true } })
        } else {
            json!({ "service": service })
        };

        let path = format!("/projects/{}/evaluate", project);
        let first = self
            .backend
            .call(Method::POST, &path, Some(body), held.as_deref(), true, None)
            .await;
        // The backend opened the project with it, so the passphrase is right for this project.
        if let (Reply::Ok(_), Some(pass)) = (&first, held.as_deref()) {
            self.confirmed(&project, pass).await;
        }
        // A 202 carries an evaluationId; poll until the result is ready.
        let mut result = first;
        if let Reply::Ok(v) = &result {
            if v.get("status").and_then(Value::as_str) == Some("RUNNING") {
                if let Some(id) = v.get("evaluationId").and_then(Value::as_str) {
                    let poll = format!("/projects/{}/evaluations/{}", project, id);
                    let mut finished = None;
                    // A review is one long model call; wait up to fifteen minutes for it.
                    for _ in 0..450 {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        match self.backend.call(Method::GET, &poll, None, held.as_deref(), false, None).await {
                            Reply::Ok(r) if r.get("status").and_then(Value::as_str) == Some("RUNNING") => {}
                            other => {
                                finished = Some(other);
                                break;
                            }
                        }
                    }
                    match finished {
                        Some(other) => result = other,
                        None => {
                            let mut still = v.clone();
                            still["note"] = json!(
                                "Still running after fifteen minutes. Call meridian_evaluate again to rejoin this \
                                 evaluation; it will not start a second one."
                            );
                            return Ok(CallToolResult::success(vec![ContentBlock::text(still.to_string())]));
                        }
                    }
                }
            }
        }

        // The review is done: bring the evidence up to date with the change it just looked at. A review that could not
        // run at all leaves the evidence alone, so the next one starts from the same revision.
        let reviewed = matches!(&result, Reply::Ok(v)
            if matches!(v.get("status").and_then(Value::as_str), Some("COMPLETE") | Some("NOT_READY")));
        let note = change.as_ref().and_then(|c| c.note.clone());
        let covered = change.as_ref().map(|c| c.described_as.clone());
        if reviewed && !quote_only {
            if let Some(c) = change.take() {
                sync_report.push(
                    self.push_evidence(&project, held.as_deref(), c.files, c.removed, Some(c.revision), "after the review").await,
                );
            }
        }
        if let Reply::Ok(v) = &mut result {
            if !sync_report.is_empty() {
                v["evidenceSync"] = Value::Array(sync_report);
            }
            if let Some(note) = note {
                v["note"] = json!(note);
            }
            if !design_left_out.is_empty() {
                v["notSent"] = json!(design_left_out);
            }
            if let Some(covered) = covered {
                v["changeReviewed"] = json!(covered);
            }
        }
        self.finish(save_review(result, &p, &project), held.is_some())
    }

    /// The project's stored source evidence: what revision it reflects and each file's hash.
    async fn fetch_evidence(&self, project: &str, passphrase: Option<&str>) -> Result<crate::change::StoredEvidence, Reply> {
        match self.backend.call(Method::GET, &format!("/projects/{project}/evidence"), None, passphrase, false, None).await {
            Reply::Ok(v) => Ok(crate::change::StoredEvidence::from_json(&v)),
            other => Err(other),
        }
    }

    /// Sends files and removals to the backend in as many calls as the limits need; the revision goes with the last, so it
    /// only advances when everything before it was accepted. Returns what happened, for the result.
    async fn push_evidence(
        &self,
        project: &str,
        passphrase: Option<&str>,
        files: Vec<crate::change::EvidenceFile>,
        removed: Vec<String>,
        revision: Option<String>,
        when: &str,
    ) -> Value {
        let (mut updated, mut gone, mut rejected) = (0u64, 0u64, Vec::new());
        let mut recorded: Option<String> = None;
        let batches = crate::change::batches(files, removed);
        let last = batches.len() - 1;
        for (i, batch) in batches.into_iter().enumerate() {
            let body = json!({
                "revision": if i == last { revision.clone() } else { None },
                "files": batch.files.iter().map(|f| json!({ "path": f.path, "content": f.content, "contentHash": f.content_hash })).collect::<Vec<_>>(),
                "removed": batch.removed,
            });
            match self.backend.call(Method::POST, &format!("/projects/{project}/evidence/sync"), Some(body), passphrase, true, None).await {
                Reply::Ok(v) => {
                    updated += v.get("updated").and_then(Value::as_u64).unwrap_or(0);
                    gone += v.get("removed").and_then(Value::as_u64).unwrap_or(0);
                    if let Some(r) = v.get("rejected").and_then(Value::as_array) {
                        rejected.extend(r.iter().cloned());
                    }
                    if i == last {
                        recorded = v.get("revision").and_then(Value::as_str).map(str::to_owned);
                    }
                }
                Reply::Failed(e) => return json!({ "when": when, "error": e, "updated": updated, "removed": gone }),
                _ => return json!({ "when": when, "error": "the passphrase was not accepted for the evidence update", "updated": updated, "removed": gone }),
            }
        }
        json!({ "when": when, "updated": updated, "removed": gone, "revision": recorded, "rejected": rejected })
    }

    #[tool(description = "Read the current Architecture Model, completeness map, open questions, \
        findings, and decisions for the project.")]
    async fn meridian_model(&self, p: Parameters<ModelParams>) -> Result<CallToolResult, McpError> {
        let p = p.0;
        let project = match self.context_for(p.context.as_deref(), p.repo_path.as_deref()) {
            Ok(id) => id,
            Err(e) => return Ok(CallToolResult::error(vec![ContentBlock::text(e)])),
        };
        self.watch(&project, p.repo_path.as_deref());
        self.forward(
            Method::GET,
            format!("/projects/{}/model?include=completeness,questions,findings,decisions", project),
            None,
            p.passphrase,
            false,
            None,
        )
        .await
    }
}

#[tool_handler]
impl ServerHandler for MeridianTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("meridian-mcp", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Meridian captures a project's architecture through an interview. If the user has no \
                 account or API key yet, start with `vitruvai_setup`. Start with \
                 `meridian_contexts` and show the user the list: they choose a context, or create one, before anything else runs. Then call `meridian_next` \
                 repeatedly: it returns what is missing as questions. Answer from the repository \
                 where you can and ask the user where you cannot, then pass the answers back (as \
                 `answers` on `meridian_next`, or as facts with `meridian_submit`). Every question comes with an \
                 `answerExample`; answer in that shape. Send observations \
                 about the project: paths, counts, short summaries, and the text of architecture documents. Tools that read or write \
                 the model need the user's Architecture Passphrase; if a tool returns \
                 `passphrase_required`, ask the user for it and retry. Never invent a passphrase. \
                 Business goals, stakeholders, their concerns and decisions that the repository does not \
                 state may be drafted from what you can see (the README, design documents, the history). \
                 Draft them, add `\"provenance\": \"INFERRED\"` to each answer so the model marks them as \
                 unconfirmed, then show the user what you drafted in plain words and ask them to confirm \
                 or correct it. Send each correction or confirmation as the same item again (same id) with \
                 `\"provenance\": \"CONFIRMED\"`. `meridian_next` lists what is still unconfirmed in \
                 `unconfirmed`; do not treat the interview as finished while it is not empty. Never mark \
                 something CONFIRMED that the user has not seen. Before a first full review, if the \
                 result is `CHOICE_REQUIRED`, ask the user whether they want a design-only review or \
                 to send the repository's source as well, and pass their answer as `include_source`. \
                 Once a project is modelled, recommend this rule to the user and follow it only after \
                 they accept it: after each commit, run `meridian_evaluate` with `review_intermediate`; \
                 if the result has `fullReviewAdvised: true`, recommend a full review with the reason \
                 in `fullReviewAdvice`, and run `review_full` only after the user accepts, because it \
                 costs more. The user can decline or withdraw the rule at any time.",
            )
    }
}

/// The project id in a `/projects/{id}/...` path.
fn project_of(path: &str) -> Option<&str> {
    path.strip_prefix("/projects/")?.split(['/', '?']).next().filter(|id| !id.is_empty())
}

/// Saves a completed review's markdown report: where `save_to` says, else in the `reviews/` of the git
/// repository (or architecture/design/admin folder) it belongs in, else the `reviews/` of `repo_path`. Adds `savedTo`, `projectVersion`,
/// and `versionSource`, or `saveError`. Any other reply passes through.
fn save_review(reply: Reply, p: &EvaluateParams, project: &str) -> Reply {
    let Reply::Ok(mut v) = reply else { return reply };
    let complete = v.get("status").and_then(Value::as_str) == Some("COMPLETE");
    if !complete || v.get("report").and_then(Value::as_str).is_none() {
        return Reply::Ok(v);
    }
    let root = match repo_root(p.repo_path.as_deref()) {
        Ok(root) => root,
        Err(e) => {
            v["saveError"] = json!(e);
            return Reply::Ok(v);
        }
    };
    // Where it goes: the user's `save_to`, else the repository's (or architecture folder's) `reviews/`, else the
    // `reviews/` of the path itself.
    let dir = match &p.save_to {
        Some(dir) => std::path::PathBuf::from(dir),
        None => {
            let found = crate::review_report::resolve_destination(&root);
            v["destinationReason"] = json!(found.reason);
            // Full reviews and intermediate reviews each have a folder inside `reviews/`.
            match v.get("service").and_then(Value::as_str).and_then(crate::review_report::subfolder) {
                Some(sub) => found.dir.join(sub),
                None => found.dir,
            }
        }
    };
    apply_save(&mut v, &dir, &root, p.version.as_deref(), project);
    Reply::Ok(v)
}

/// Whether `service` names the intermediate (single change) review, in any of the spellings an agent is likely to use.
fn is_extract_design(service: &str) -> bool {
    let norm = service.trim().to_uppercase().replace(['-', ' '], "_");
    matches!(norm.as_str(), "EXTRACT_DESIGN" | "DESIGN_EXTRACTION")
}

fn is_intermediate(service: &str) -> bool {
    let norm = service.trim().to_uppercase().replace(['-', ' '], "_");
    matches!(norm.as_str(), "REVIEW_INTERMEDIATE" | "INTERMEDIATE" | "INTERMEDIATE_REVIEW" | "CHANGE_REVIEW")
}

fn repo_root(repo_path: Option<&str>) -> Result<std::path::PathBuf, String> {
    match repo_path {
        Some(path) => Ok(std::path::PathBuf::from(path)),
        None => std::env::current_dir().map_err(|e| format!("no repository path and no working directory: {e}")),
    }
}

fn apply_save(v: &mut Value, dir: &std::path::Path, root: &std::path::Path, version: Option<&str>, project: &str) {
    match crate::review_report::save(dir, root, version, project, v) {
        Ok(saved) => {
            v["savedTo"] = json!(saved.path.display().to_string());
            v["projectVersion"] = json!(saved.version);
            v["versionSource"] = json!(saved.version_source);
        }
        Err(e) => v["saveError"] = json!(e),
    }
}

#[cfg(test)]
mod observation_tests {
    use super::*;

    #[test]
    fn a_source_observation_serializes_with_its_path_and_content() {
        let o: Observation = serde_json::from_value(serde_json::json!({
            "kind": "SOURCE", "path": "src/Bus.java", "content": "class Bus {}"
        }))
        .unwrap();
        let v = serde_json::to_value(&o).unwrap();
        assert_eq!(v["kind"], "SOURCE");
        assert_eq!(v["path"], "src/Bus.java");
        assert_eq!(v["content"], "class Bus {}");
    }
}

#[cfg(test)]
mod service_name_tests {
    use super::is_intermediate;

    #[test]
    fn the_intermediate_review_is_recognised_in_the_spellings_an_agent_uses() {
        for name in ["review_intermediate", "REVIEW_INTERMEDIATE", "intermediate", "Intermediate Review", "change-review"] {
            assert!(is_intermediate(name), "{name}");
        }
        for name in ["review_full", "review", "design", ""] {
            assert!(!is_intermediate(name), "{name}");
        }
    }
}

#[cfg(test)]
mod project_path_tests {
    use super::project_of;

    #[test]
    fn the_project_is_read_from_a_project_path() {
        assert_eq!(project_of("/projects/abc-123/next"), Some("abc-123"));
        assert_eq!(project_of("/projects/abc-123/model?include=completeness"), Some("abc-123"));
        assert_eq!(project_of("/projects/abc-123"), Some("abc-123"));
        assert_eq!(project_of("/account"), None);
        assert_eq!(project_of("/projects/"), None);
    }
}

#[cfg(test)]
mod human_review_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    /// A one-thread HTTP server that answers 200 with `{}` and records each request's line, passphrase header and body.
    fn serve() -> (String, Arc<Mutex<Vec<(String, bool, String)>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buf = [0u8; 16384];
                let n = stream.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let line = head.lines().next().unwrap_or("").to_owned();
                let body = head.split("\r\n\r\n").nth(1).unwrap_or("").to_owned();
                let passphrase = head.to_lowercase().contains("x-architecture-passphrase: pw");
                log.lock().unwrap().push((line, passphrase, body));
                let reply = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        (addr, seen)
    }

    fn tools(addr: &str) -> MeridianTools {
        let backend = Backend::new(crate::config::Config { api_url: addr.to_owned(), api_key: Some("key".to_owned()) }).unwrap();
        MeridianTools::new(backend, crate::store::Store::open("http://unused.invalid"))
    }

    fn params(v: Value) -> Parameters<HumanReviewParams> {
        Parameters(serde_json::from_value(v).unwrap())
    }

    fn text(r: &CallToolResult) -> String {
        serde_json::to_string(r).unwrap()
    }

    #[tokio::test]
    async fn each_action_calls_its_route_with_what_it_needs() {
        let (addr, seen) = serve();
        let t = tools(&addr);
        let id = "3f2c0a52-1d44-4a8e-9a57-0e5c2a2f6b10";

        t.meridian_human_review(params(json!({ "action": "list" }))).await.unwrap();
        t.meridian_human_review(params(json!({ "action": "get", "request_id": id }))).await.unwrap();
        t.meridian_human_review(params(json!({ "action": "confirm", "request_id": id, "consent": true, "passphrase": "pw" }))).await.unwrap();
        t.meridian_human_review(params(json!({ "action": "cancel", "request_id": id }))).await.unwrap();
        t.meridian_human_review(params(json!({ "action": "result", "request_id": id, "passphrase": "pw" }))).await.unwrap();

        // Starting up also reads the project list; only the human-review calls matter here.
        let seen: Vec<_> = seen.lock().unwrap().iter().filter(|r| r.0.contains("/human-reviews")).cloned().collect();
        assert_eq!(seen.len(), 5);
        assert!(seen[0].0.starts_with("GET /mcp/v1/human-reviews "), "{}", seen[0].0);
        assert!(seen[1].0.starts_with(&format!("GET /mcp/v1/human-reviews/{id} ")), "{}", seen[1].0);
        assert!(seen[2].0.starts_with(&format!("POST /mcp/v1/human-reviews/{id}/confirm ")), "{}", seen[2].0);
        assert!(seen[2].1, "confirm sends the passphrase");
        assert!(seen[2].2.contains("\"consent\":true"), "{}", seen[2].2);
        assert!(seen[3].0.starts_with(&format!("POST /mcp/v1/human-reviews/{id}/cancel ")), "{}", seen[3].0);
        assert!(seen[4].0.starts_with(&format!("GET /mcp/v1/human-reviews/{id}/result ")), "{}", seen[4].0);
        assert!(seen[4].1, "result sends the passphrase");
    }

    #[tokio::test]
    async fn a_request_id_that_is_not_an_id_is_refused_before_anything_is_sent() {
        let (addr, seen) = serve();
        let t = tools(&addr);
        for bad in ["", "../account", "a/b", "x?y=1"] {
            let r = t.meridian_human_review(params(json!({ "action": "get", "request_id": bad }))).await.unwrap();
            assert!(text(&r).contains("request_id"), "{bad}");
        }
        let r = t.meridian_human_review(params(json!({ "action": "confirm" }))).await.unwrap();
        assert!(text(&r).contains("request_id"));
        assert!(seen.lock().unwrap().iter().all(|r| !r.0.contains("/human-reviews")));
    }

    #[tokio::test]
    async fn an_unknown_action_and_a_quote_without_a_kind_say_what_is_allowed() {
        let (addr, seen) = serve();
        let t = tools(&addr);
        let r = t.meridian_human_review(params(json!({ "action": "buy" }))).await.unwrap();
        assert!(text(&r).contains("quote"));
        let r = t.meridian_human_review(params(json!({ "action": "quote" }))).await.unwrap();
        assert!(text(&r).contains("full_service"));
        assert!(seen.lock().unwrap().iter().all(|r| !r.0.contains("/human-reviews")));
    }
}
