//! Tabs: request drafts, collection/folder editors and environment editors.
use super::{AppState, Section};
use crate::{views, widgets::confirm::Confirm};
use packet_core::*;
use packet_engine::SendResult;
use std::{sync::Arc, time::Instant};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub enum ReqSection { #[default] Params, Auth, Headers, Body, Scripts, Variables, Checks, Settings, Docs, Notes }

pub struct RequestTab {
    /// Owning collection, when saved in one.
    pub collection: Option<Id>,
    pub draft: Request,
    pub saved: Option<Request>,
    pub section: ReqSection,
    pub result: Option<Arc<SendResult>>,
    pub cancel: Option<CancellationToken>,
    pub started: Instant,
    pub download_after: bool,
    /// Server-sent events of a streaming response.
    pub events: Vec<SessionEvent>,
    pub view: views::response::ViewState,
    pub schema: Option<Arc<packet_proto::graphql::Schema>>,
    /// Bodies of the other modes, so switching back does not lose them.
    pub stash: Vec<Body>,
}
impl RequestTab {
    pub fn new(draft: Request) -> Self {
        Self { collection: None, draft, saved: None, section: ReqSection::Params, result: None, cancel: None, started: Instant::now(), download_after: false, events: vec![], view: Default::default(), schema: None, stash: vec![] }
    }
    /// Cancels an in-flight send. Views use this because their tab is moved out of `tabs` while drawing.
    pub fn cancel_now(&mut self) -> bool { self.cancel.take().inspect(|c| c.cancel()).is_some() }
    pub fn dirty(&self) -> bool {
        match &self.saved {
            Some(s) => *s != self.draft,
            None => self.draft != Request { id: self.draft.id.clone(), name: self.draft.name.clone(), protocol: self.draft.protocol.clone(), method: self.draft.method.clone(), ..Default::default() },
        }
    }
}

#[derive(Clone, Default, PartialEq)]
pub struct Container { pub name: String, pub docs: String, pub auth: Auth, pub scripts: Scripts, pub settings: RequestSettings, pub variables: Vec<Variable>, pub headers: Vec<KeyValue>, pub captures: Vec<Capture>, pub tags: Vec<String>,
    /// Collections only.
    pub environments: Vec<Environment>, pub client_certs: Vec<ClientCert>, pub proxy: Option<ProxySettings> }

#[derive(Clone, Copy, PartialEq, Default)]
pub enum ContainerSection { #[default] Overview, Auth, Headers, Scripts, Variables, Environments, Network, Settings, Versions, Notes }

pub struct ContainerTab { pub collection: Id, pub folder: Option<Id>, pub draft: Container, pub saved: Container, pub section: ContainerSection }

/// `env == None` edits the globals.
pub struct EnvTab { pub env: Option<Id>, pub draft: Environment, pub saved: Environment }

pub enum TabKind {
    Request(Box<RequestTab>),
    Container(Box<ContainerTab>),
    Env(Box<EnvTab>),
    /// Placeholder while a view borrows the tab's content.
    Taken,
}

pub struct Tab { pub id: u64, pub preview: bool, pub kind: TabKind }

impl Tab {
    pub fn title(&self) -> String {
        match &self.kind {
            TabKind::Request(r) => if r.saved.is_none() && r.draft.name == "Untitled Request" && !r.draft.url.is_empty() { r.draft.url.clone() } else { r.draft.name.clone() },
            TabKind::Container(c) => c.draft.name.clone(),
            TabKind::Env(e) => e.draft.name.clone(),
            TabKind::Taken => String::new(),
        }
    }
    pub fn dirty(&self) -> bool {
        match &self.kind {
            TabKind::Request(r) => r.dirty(),
            TabKind::Container(c) => c.draft != c.saved,
            TabKind::Env(e) => e.draft != e.saved,
            TabKind::Taken => false,
        }
    }
    /// Short label shown before the title.
    pub fn method(&self) -> Option<String> {
        match &self.kind { TabKind::Request(r) => Some(method_label(&r.draft)), _ => None }
    }
}

pub fn method_label(r: &Request) -> String {
    match &r.protocol {
        Protocol::Http => if matches!(r.body, Body::GraphQl { .. }) { "GQL".into() } else { r.method.clone() },
        Protocol::WebSocket { .. } => "WS".into(),
        Protocol::SocketIo { .. } => "SIO".into(),
        Protocol::Grpc { .. } => "GRPC".into(),
        Protocol::Mqtt { .. } => "MQTT".into(),
        Protocol::Kafka { .. } => "KAFKA".into(),
        Protocol::Mcp { .. } => "MCP".into(),
        Protocol::Ai { .. } => "AI".into(),
    }
}

pub fn protocols() -> Vec<(&'static str, Protocol)> {
    vec![
        ("HTTP", Protocol::Http),
        ("WebSocket", Protocol::WebSocket { message: String::new(), subprotocols: String::new() }),
        ("Socket.IO", Protocol::SocketIo { version: 4, path: "/socket.io".into(), event: "message".into(), message: String::new(), listen: vec![], ack: false }),
        ("gRPC", Protocol::Grpc { proto_files: vec![], import_paths: vec![], use_reflection: true, method: String::new(), message: "{}".into(), metadata: vec![], tls: false }),
        ("MQTT", Protocol::Mqtt { version: 5, client_id: String::new(), username: String::new(), password: String::new(), keep_alive_s: 60, clean: true, topics: vec![], publish_topic: String::new(), message: String::new(), qos: 0, retain: false }),
        ("Kafka", Protocol::Kafka { brokers: "localhost:9092".into(), topic: String::new(), group: String::new(), key: String::new(), message: String::new(), partition: None }),
        ("MCP", Protocol::Mcp { transport: McpTransport::Http, command: String::new(), method: "tools/list".into(), arguments: "{}".into() }),
        ("AI request", Protocol::Ai { provider: "anthropic".into(), model: "claude-opus-5-6".into(), system: String::new(), prompt: String::new(), temperature: None, max_tokens: Some(1024) }),
    ]
}

impl AppState {
    pub fn active_tab(&self) -> Option<&Tab> { self.tabs.get(self.active) }
    pub fn active_tab_mut(&mut self) -> Option<&mut Tab> { self.tabs.get_mut(self.active) }
    pub fn tab_index(&self, id: u64) -> Option<usize> { self.tabs.iter().position(|t| t.id == id) }
    pub fn request_tab_mut(&mut self, id: u64) -> Option<&mut RequestTab> {
        match self.tabs.iter_mut().find(|t| t.id == id) { Some(Tab { kind: TabKind::Request(r), .. }) => Some(r), _ => None }
    }

    pub fn activate(&mut self, index: usize) {
        if index >= self.tabs.len() { return; }
        if let Some(cur) = self.tabs.get(self.active).map(|t| t.id) && cur != self.tabs[index].id {
            self.back.push(cur);
            self.forward.clear();
        }
        self.active = index;
        if !matches!(self.section, Section::Collections | Section::Environments | Section::History) {
            self.section = Section::Collections;
        }
    }

    /// Back/forward through previously active tabs.
    pub fn navigate(&mut self, back: bool) {
        loop {
            let Some(id) = (if back { self.back.pop() } else { self.forward.pop() }) else { return };
            if let Some(i) = self.tab_index(id) {
                if let Some(cur) = self.tabs.get(self.active).map(|t| t.id) { if back { self.forward.push(cur) } else { self.back.push(cur) } }
                self.active = i;
                return;
            }
        }
    }

    pub fn push_tab(&mut self, kind: TabKind, preview: bool) -> u64 {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let preview = preview && !self.ui.always_new_tab;
        // A preview tab is reused until the user edits or pins it.
        if preview && let Some(i) = self.tabs.iter().position(|t| t.preview && !t.dirty()) {
            self.stream.closed(self.tabs[i].id);
            self.tabs[i] = Tab { id, preview, kind };
            self.activate(i);
        } else {
            let at = self.tabs.len();
            self.tabs.push(Tab { id, preview, kind });
            self.activate(at);
        }
        id
    }

    pub fn new_request(&mut self, request: Request) -> u64 {
        self.push_tab(TabKind::Request(Box::new(RequestTab::new(request))), false)
    }
    pub fn new_protocol(&mut self, name: &str, protocol: Protocol) {
        let method = if matches!(protocol, Protocol::Http) { "GET" } else { "" };
        let name = if matches!(protocol, Protocol::Http) { "Untitled Request".to_string() } else { format!("Untitled {name}") };
        self.new_request(Request { name, method: method.into(), protocol, ..Default::default() });
    }

    pub fn open_request(&mut self, collection: &str, id: &str, pin: bool) {
        if let Some(i) = self.tabs.iter().position(|t| matches!(&t.kind, TabKind::Request(r) if r.draft.id == id && r.collection.as_deref() == Some(collection))) {
            if pin { self.tabs[i].preview = false; }
            return self.activate(i);
        }
        let Some(Item::Request(r)) = self.collection(collection).and_then(|c| c.find(id)) else { return };
        let mut tab = RequestTab::new((**r).clone());
        tab.collection = Some(collection.into());
        tab.saved = Some(tab.draft.clone());
        self.push_tab(TabKind::Request(Box::new(tab)), !pin);
    }

    pub fn open_container(&mut self, collection: &str, folder: Option<&str>, pin: bool) {
        if let Some(i) = self.tabs.iter().position(|t| matches!(&t.kind, TabKind::Container(c) if c.collection == collection && c.folder.as_deref() == folder)) {
            if pin { self.tabs[i].preview = false; }
            return self.activate(i);
        }
        let Some(data) = self.container_data(collection, folder) else { return };
        let tab = ContainerTab { collection: collection.into(), folder: folder.map(Into::into), draft: data.clone(), saved: data, section: Default::default() };
        self.push_tab(TabKind::Container(Box::new(tab)), !pin);
    }

    pub fn container_data(&self, collection: &str, folder: Option<&str>) -> Option<Container> {
        let c = self.collection(collection)?;
        match folder {
            None => Some(Container { name: c.name.clone(), docs: c.docs.clone(), auth: c.auth.clone(), scripts: c.scripts.clone(), settings: c.settings.clone(), variables: c.variables.clone(), headers: c.headers.clone(), captures: c.captures.clone(), tags: c.tags.clone(), environments: c.environments.clone(), client_certs: c.client_certs.clone(), proxy: c.proxy.clone() }),
            Some(f) => match c.find(f)? {
                Item::Folder(f) => Some(Container { name: f.name.clone(), docs: f.docs.clone(), auth: f.auth.clone(), scripts: f.scripts.clone(), settings: f.settings.clone(), variables: f.variables.clone(), headers: f.headers.clone(), captures: f.captures.clone(), tags: f.tags.clone(), ..Default::default() }),
                Item::Request(_) => None,
            },
        }
    }

    pub fn open_env(&mut self, env: Option<&str>, pin: bool) {
        if let Some(i) = self.tabs.iter().position(|t| matches!(&t.kind, TabKind::Env(e) if e.env.as_deref() == env)) {
            if pin { self.tabs[i].preview = false; }
            return self.activate(i);
        }
        let data = match env {
            Some(id) => match self.ws.environments.iter().find(|e| e.id == id) { Some(e) => e.clone(), None => return },
            None => Environment { id: "globals".into(), name: "Globals".into(), variables: self.ws.globals.clone(), ..Default::default() },
        };
        let tab = EnvTab { env: env.map(Into::into), draft: data.clone(), saved: data };
        self.push_tab(TabKind::Env(Box::new(tab)), !pin);
    }

    /// Asks first when the tab has unsaved changes and the setting says so.
    pub fn close_tab(&mut self, id: u64, force: bool) {
        let Some(i) = self.tab_index(id) else { return };
        if !force && self.settings.confirm_close_unsaved && self.tabs[i].dirty() {
            self.activate(i);
            let body = format!("“{}” has unsaved changes.", self.tabs[i].title());
            self.confirm = Some(Confirm::new("Save changes before closing?", body, "Save", move |app| {
                if let Some(i) = app.tab_index(id) && app.save_tab(i, Some(id)) { app.close_tab(id, true); }
            }).alt("Don't save", move |app| app.close_tab(id, true)));
            return;
        }
        let mut tab = self.tabs.remove(i);
        if let TabKind::Request(r) = &mut tab.kind && let Some(c) = r.cancel.take() { c.cancel(); }
        self.stream.closed(tab.id);
        if i < self.active || self.active >= self.tabs.len() { self.active = self.active.saturating_sub(1); }
        self.closed.push(tab);
        if self.closed.len() > 20 { self.closed.remove(0); }
    }

    pub fn close_many(&mut self, keep: Option<u64>, force: bool) {
        let ids: Vec<u64> = self.tabs.iter().filter(|t| Some(t.id) != keep).map(|t| t.id).collect();
        let dirty = self.tabs.iter().filter(|t| Some(t.id) != keep && t.dirty()).count();
        if !force && dirty > 0 && self.settings.confirm_close_unsaved {
            self.confirm = Some(Confirm::new("Discard unsaved changes?", format!("{dirty} tab(s) have unsaved changes that will be lost."), "Close all", move |app| {
                for id in ids { app.close_tab(id, true); }
            }).danger());
            return;
        }
        for id in ids { self.close_tab(id, true); }
    }

    pub fn reopen_closed(&mut self, index: Option<usize>) {
        if self.closed.is_empty() { return; }
        let i = index.unwrap_or(self.closed.len() - 1).min(self.closed.len() - 1);
        let tab = self.closed.remove(i);
        let at = self.tabs.len();
        self.tabs.push(tab);
        self.activate(at);
    }

    pub fn duplicate_tab(&mut self, i: usize) {
        let Some(Tab { kind: TabKind::Request(r), .. }) = self.tabs.get(i) else { return };
        let mut draft = r.draft.clone();
        draft.id = new_id();
        draft.name = format!("{} copy", draft.name);
        self.new_request(draft);
    }

    /// Returns false when nothing was written (a destination is needed, or writing failed).
    /// `close_after` closes the tab once a "Save as" dialog completes.
    pub fn save_tab(&mut self, i: usize, close_after: Option<u64>) -> bool {
        let Some(id) = self.tabs.get(i).map(|t| t.id) else { return false };
        self.sync_outside();
        if self.tab_clash(id) { self.files.show_clash = true; return false; }
        let Some(i) = self.tab_index(id) else { return false };
        let Some(tab) = self.tabs.get_mut(i) else { return false };
        tab.preview = false;
        let tab_id = tab.id;
        match &mut tab.kind {
            TabKind::Request(r) => {
                let (draft, coll) = (r.draft.clone(), r.collection.clone());
                let exists = coll.as_ref().is_some_and(|c| self.collection(c).is_some_and(|c| c.find(&draft.id).is_some()));
                if !exists {
                    self.dialog = Some(views::dialogs::Dialog::save_request(tab_id, &draft, coll, close_after.is_some()));
                    return false;
                }
                let coll = coll.unwrap();
                if !self.upsert_request(&coll, None, draft.clone()) { return false; }
                if let Some(r) = self.request_tab_mut(tab_id) { r.saved = Some(draft); }
            }
            TabKind::Container(c) => {
                let (coll, folder, d) = (c.collection.clone(), c.folder.clone(), c.draft.clone());
                if self.refuse_read_only() { return false; }
                let data = d.clone();
                let Some(col) = self.collection_mut(&coll) else { return false };
                match folder {
                    None => { col.name = d.name; col.docs = d.docs; col.auth = d.auth; col.scripts = d.scripts; col.settings = d.settings; col.variables = d.variables; col.headers = d.headers; col.captures = d.captures; col.tags = d.tags; col.environments = d.environments; col.client_certs = d.client_certs; col.proxy = d.proxy; }
                    Some(f) => match col.find_mut(&f) {
                        Some(Item::Folder(f)) => { f.name = d.name; f.docs = d.docs; f.auth = d.auth; f.scripts = d.scripts; f.settings = d.settings; f.variables = d.variables; f.headers = d.headers; f.captures = d.captures; f.tags = d.tags; }
                        _ => return false,
                    },
                }
                if !self.try_save_collection(&coll) { return false; }
                if let Some(TabKind::Container(c)) = self.tabs.iter_mut().find(|t| t.id == id).map(|t| &mut t.kind) { c.saved = data; }
            }
            TabKind::Env(e) => {
                let (env, data) = (e.env.clone(), e.draft.clone());
                if self.refuse_read_only() { return false; }
                let written = match env {
                    Some(env) => {
                        match self.ws.environments.iter_mut().find(|x| x.id == env) {
                            Some(x) => *x = data.clone(),
                            // A copy, or one deleted outside: saving creates it.
                            None => self.ws.environments.push(data.clone()),
                        }
                        self.try_save_environment(&env)
                    }
                    None => { self.ws.globals = data.variables.clone(); self.try_save_misc() }
                };
                if !written { return false; }
                if let Some(TabKind::Env(e)) = self.tabs.iter_mut().find(|t| t.id == id).map(|t| &mut t.kind) { e.saved = data; }
            }
            TabKind::Taken => return false,
        }
        true
    }

    /// Drops tabs whose entity was deleted, without prompting.
    pub fn drop_tabs(&mut self, gone: impl Fn(&Tab) -> bool) {
        let ids: Vec<u64> = self.tabs.iter().filter(|t| gone(t)).map(|t| t.id).collect();
        for id in ids {
            // A dirty draft survives as an unsaved request so work is not lost.
            if let Some(i) = self.tab_index(id) {
                if self.tabs[i].dirty() && let TabKind::Request(r) = &mut self.tabs[i].kind { r.collection = None; r.saved = None; }
                else { self.close_tab(id, true); }
            }
        }
    }
}
