//! External secret managers: HashiCorp Vault, AWS, Azure, GCP and 1Password Connect.
//! Settings hold the non-secret part; the credential is the vault entry `sm:<name>` (JSON).
use super::*;
use anyhow::{Context, anyhow, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::LazyLock;

/// Fetched secrets for this session, keyed by account (settings and credential) and path.
static CACHE: LazyLock<Mutex<HashMap<(u64, String), Value>>> = LazyLock::new(Default::default);

/// Forgets every fetched value.
pub fn clear() { CACHE.lock().clear(); }

/// The hosts a manager's secrets may be sent to: `config["allowed_hosts"]`, comma separated and matched like vault
/// domains. `None` = any host.
pub(crate) fn host_rule(engine: &Engine, reference: &str) -> Option<vault::Secret> {
    let name = reference.split('/').next().unwrap_or_default();
    let list = engine.client.settings.secret_managers.iter().find(|m| m.name == name)?.config.get("allowed_hosts")?;
    let domains: Vec<String> = list.split(',').map(str::trim).filter(|d| !d.is_empty()).map(str::to_owned).collect();
    (!domains.is_empty()).then(|| vault::Secret { name: name.to_owned(), value: String::new(), domains, enabled: true })
}
pub(crate) fn allowed(engine: &Engine, reference: &str, host: &str) -> bool { host_rule(engine, reference).is_none_or(|rule| rule.allows(host)) }

/// `fetch` for values that are about to be sent to `host`. The rule is checked before the cache is consulted.
pub async fn fetch_for(engine: &Engine, refs: &[String], host: &str) -> anyhow::Result<vars::Map> {
    if let Some(r) = refs.iter().find(|r| !allowed(engine, r, host)) {
        bail!("secret '{r}' may not be sent to '{host}'; add the host to the manager's allowed_hosts");
    }
    fetch(engine, refs).await
}

/// Values for `{{secret:<manager>/<path>[#field]}}` references, keyed by the reference itself. No host rule is
/// applied: anything about to be sent uses `fetch_for`.
pub async fn fetch(engine: &Engine, refs: &[String]) -> anyhow::Result<vars::Map> {
    let mut out = vars::Map::new();
    for reference in refs {
        let (manager, rest) = reference.split_once('/').with_context(|| format!("secret reference '{reference}' is not '<manager>/<path>'"))?;
        let (path, field) = rest.split_once('#').map_or((rest, None), |(p, f)| (p, Some(f)));
        ensure!(!path.is_empty(), "secret reference '{reference}' has no path");
        let mut account = Account::open(engine, manager)?;
        let key = (account.identity(), path.to_owned());
        let cached = CACHE.lock().get(&key).cloned();
        let value = match cached {
            Some(v) => v,
            None => {
                let v = account.read(path).await.map_err(|e| account.explain(e))?;
                CACHE.lock().insert(key, v.clone());
                v
            }
        };
        let value = select(&value, field, account.provider).map_err(|e| account.explain(e))?;
        out.insert(reference.clone(), value);
    }
    Ok(out)
}

/// Signs in and lists or looks up something harmless, to check settings and credential.
pub async fn test(engine: &Engine, name: &str) -> anyhow::Result<()> {
    let mut account = Account::open(engine, name)?;
    account.check().await.map_err(|e| account.explain(e))
}

fn text(v: &Value) -> String { v.as_str().map_or_else(|| v.to_string(), str::to_owned) }

/// A secret is a string or an object of fields.
fn select(v: &Value, field: Option<&str>, provider: Provider) -> anyhow::Result<String> {
    let parsed;
    let object = match v {
        Value::Object(o) => Some(o),
        Value::String(s) if field.is_some() => { parsed = serde_json::from_str::<Value>(s).ok(); parsed.as_ref().and_then(Value::as_object) }
        _ => None,
    };
    if let Some(f) = field {
        return object.and_then(|o| o.get(f)).map(text).with_context(|| format!("the secret has no field '{f}'"));
    }
    match object {
        Some(o) if provider == Provider::OnePassword => o.get("password").map(text).context("the item has no 'password' field; name one with #field"),
        Some(o) if o.len() == 1 => Ok(o.values().next().map(text).unwrap_or_default()),
        _ => Ok(text(v)),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Provider { HashiCorp, Aws, Azure, Gcp, OnePassword }

struct Account {
    name: String,
    provider: Provider,
    config: indexmap::IndexMap<String, String>,
    credential: Value,
    client: packet_net::http::Client,
    /// Bearer or Vault token obtained during this call.
    token: Option<String>,
}

struct Call<'a> { method: &'a str, url: url::Url, headers: Vec<KeyValue>, body: Option<(&'a str, String)>, auth: Auth, step: &'a str }

/// TLS is required except on the loopback interface.
fn endpoint(text: &str) -> anyhow::Result<url::Url> {
    let url = url::Url::parse(text.trim()).map_err(|_| anyhow!("the configured address is not a URL"))?;
    ensure!(url.host_str().is_some() && url.username().is_empty() && url.password().is_none(), "the configured address must be a plain URL without credentials");
    ensure!(url.scheme() == "https" || (url.scheme() == "http" && loopback(&url)), "the address must use https (http is allowed only for localhost)");
    Ok(url)
}
fn loopback(u: &url::Url) -> bool {
    match u.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(a)) => a.is_loopback(),
        Some(url::Host::Ipv6(a)) => a.is_loopback(),
        None => false,
    }
}
/// Appends percent-encoded path segments; `.` and `..` would change the target.
fn join(base: &url::Url, segments: &[&str]) -> anyhow::Result<url::Url> {
    let mut url = base.clone();
    ensure!(segments.iter().all(|s| !matches!(*s, "." | "..")), "the secret path must not contain '.' or '..'");
    url.path_segments_mut().map_err(|()| anyhow!("the configured address cannot have a path"))?.pop_if_empty().extend(segments.iter().filter(|s| !s.is_empty()));
    Ok(url)
}
fn parts(path: &str) -> impl Iterator<Item = &str> { path.split('/').filter(|s| !s.is_empty()) }
fn form(pairs: &[(&str, &str)]) -> Option<(&'static str, String)> {
    Some(("application/x-www-form-urlencoded", url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish()))
}

impl Account {
    fn open(engine: &Engine, name: &str) -> anyhow::Result<Self> {
        let settings = &engine.client.settings;
        let manager = settings.secret_managers.iter().find(|m| m.name == name).with_context(|| format!("no secret manager named '{name}' in the settings"))?;
        let provider = match manager.provider.as_str() {
            "hashicorp" => Provider::HashiCorp, "aws" => Provider::Aws, "azure" => Provider::Azure, "gcp" => Provider::Gcp, "1password" => Provider::OnePassword,
            p => bail!("secret manager '{name}' has unknown provider '{p}'"),
        };
        let entry = format!("sm:{name}");
        let (unlocked, stored) = {
            let vault = engine.vault.lock();
            (vault.is_some(), vault.as_ref().and_then(|v| v.secrets.iter().find(|s| s.enabled && s.name == entry)).map(|s| s.value.clone()))
        };
        let credential = match stored {
            Some(s) => serde_json::from_str::<Value>(&s).ok().filter(Value::is_object).with_context(|| format!("vault entry '{entry}' is not a JSON object"))?,
            // An AWS profile brings its own keys.
            None if provider == Provider::Aws && manager.config.get("profile").is_some_and(|p| !p.is_empty()) => json!({}),
            None if !unlocked => bail!("the vault is locked; secret manager '{name}' needs its entry '{entry}'"),
            None => bail!("the vault has no entry '{entry}' with the credential of secret manager '{name}'"),
        };
        let mut s = (**settings).clone();
        s.request.verify_tls = Some(true);
        s.send_request_id = false;
        Ok(Self { name: name.into(), provider, config: manager.config.clone(), credential, client: packet_net::http::Client::new(s, Default::default()), token: None })
    }

    fn label(&self) -> &'static str {
        match self.provider { Provider::HashiCorp => "hashicorp", Provider::Aws => "aws", Provider::Azure => "azure", Provider::Gcp => "gcp", Provider::OnePassword => "1password" }
    }
    fn identity(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (&self.name, self.label(), self.credential.to_string()).hash(&mut h);
        for (k, v) in &self.config { (k, v).hash(&mut h); }
        h.finish()
    }
    /// Names the manager and removes anything secret that an underlying error might quote.
    fn explain(&self, e: anyhow::Error) -> anyhow::Error {
        let secrets = self.credential.as_object().into_iter().flatten().filter_map(|(_, v)| v.as_str()).map(str::to_owned).chain(self.token.clone());
        let message = secrets.filter(|s| s.len() >= 4).fold(format!("{e:#}"), |m, s| m.replace(&s, "***"));
        anyhow!("secret manager '{}' ({}): {message}", self.name, self.label())
    }
    fn option(&self, key: &str) -> Option<&str> { self.config.get(key).map(|v| v.trim()).filter(|v| !v.is_empty()) }
    fn setting(&self, key: &str) -> anyhow::Result<&str> { self.option(key).with_context(|| format!("the setting '{key}' is missing")) }
    fn credential(&self, key: &str) -> anyhow::Result<&str> {
        self.credential.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()).with_context(|| format!("the credential in the vault has no '{key}'"))
    }

    /// One request; a non-2xx status fails without quoting the response.
    async fn call(&self, c: Call<'_>) -> anyhow::Result<Value> {
        let step = c.step;
        let mut client = self.client.clone();
        if loopback(&c.url) {
            // A proxy must never see plain-text credentials meant for this machine.
            let mut s = (*client.settings).clone();
            s.proxy = ProxySettings { use_system: false, respect_env: false, custom: false, ..Default::default() };
            client = packet_net::http::Client::new(s, Default::default());
        }
        let mut headers = c.headers;
        let body = match c.body {
            Some((mime, text)) => { headers.push(KeyValue::new("Content-Type", mime)); Body::Raw { lang: RawLang::Text, text } }
            None => Body::None,
        };
        let mut url = c.url;
        let params = url.query_pairs().map(|(k, v)| KeyValue::new(k, v)).collect();
        url.set_query(None);
        let request = Request { method: c.method.into(), url: url.into(), params, headers, body, ..Default::default() };
        let settings = RequestSettings { verify_tls: Some(true), follow_redirects: Some(false), disable_cookies: Some(true), timeout_ms: Some(20_000), max_response_bytes: Some(1 << 20), ..Default::default() };
        let response = client.send(&request, &c.auth, &settings, CancellationToken::new()).await.map_err(|e| anyhow!("{step}: {e:#}"))?;
        ensure!((200..300).contains(&response.status), "{step}: HTTP {}", response.status);
        ensure!(!response.truncated, "{step}: the response is too large");
        serde_json::from_slice(&response.body).map_err(|_| anyhow!("{step}: HTTP {} without a JSON body", response.status))
    }
    async fn get(&self, url: url::Url, headers: Vec<KeyValue>, step: &str) -> anyhow::Result<Value> {
        self.call(Call { method: "GET", url, headers, body: None, auth: Auth::None, step }).await
    }
    async fn post(&self, url: url::Url, headers: Vec<KeyValue>, body: Option<(&str, String)>, step: &str) -> anyhow::Result<Value> {
        self.call(Call { method: "POST", url, headers, body, auth: Auth::None, step }).await
    }

    async fn read(&mut self, path: &str) -> anyhow::Result<Value> {
        match self.provider {
            Provider::HashiCorp => self.hashicorp_read(path).await,
            Provider::Aws => {
                let v = self.aws("GetSecretValue", json!({ "SecretId": path })).await?;
                v.get("SecretString").or_else(|| v.get("SecretBinary")).cloned().context("read: the answer holds no secret value")
            }
            Provider::Azure => {
                let bearer = self.azure_login().await?;
                let base = endpoint(self.setting("vault_url")?)?;
                let mut segments = vec!["secrets"];
                segments.extend(parts(path));
                ensure!(segments.len() <= 3, "an Azure secret path is '<name>' or '<name>/<version>'");
                let mut url = join(&base, &segments)?;
                url.query_pairs_mut().append_pair("api-version", "7.4");
                self.get(url, vec![bearer], "read").await?.get("value").cloned().context("read: the answer holds no value")
            }
            Provider::Gcp => {
                let bearer = self.gcp_login().await?;
                let (project, base) = self.gcp_target()?;
                let (name, version) = path.split_once('/').unwrap_or((path, "latest"));
                let url = join(&base, &["v1", "projects", &project, "secrets", name, "versions", &format!("{version}:access")])?;
                let v = self.get(url, vec![bearer], "read").await?;
                let data = v.pointer("/payload/data").and_then(Value::as_str).context("read: the answer holds no payload")?;
                let bytes = STANDARD.decode(data).context("read: the payload is not base64")?;
                Ok(Value::String(String::from_utf8(bytes).map_err(|_| anyhow!("read: the secret is not text"))?))
            }
            Provider::OnePassword => self.onepassword_read(path).await,
        }
    }

    async fn check(&mut self) -> anyhow::Result<()> {
        match self.provider {
            Provider::HashiCorp => {
                let token = self.hashicorp_login().await?;
                let url = join(&self.hashicorp_base()?, &["v1", "auth", "token", "lookup-self"])?;
                self.get(url, token, "token check").await?;
            }
            Provider::Aws => { self.aws("ListSecrets", json!({ "MaxResults": 1 })).await?; }
            Provider::Azure => {
                let bearer = self.azure_login().await?;
                let mut url = join(&endpoint(self.setting("vault_url")?)?, &["secrets"])?;
                url.query_pairs_mut().append_pair("api-version", "7.4").append_pair("maxresults", "1");
                self.get(url, vec![bearer], "list").await?;
            }
            Provider::Gcp => {
                let bearer = self.gcp_login().await?;
                let (project, base) = self.gcp_target()?;
                let mut url = join(&base, &["v1", "projects", &project, "secrets"])?;
                url.query_pairs_mut().append_pair("pageSize", "1");
                self.get(url, vec![bearer], "list").await?;
            }
            Provider::OnePassword => {
                let (base, headers) = self.onepassword()?;
                self.get(join(&base, &["v1", "vaults"])?, headers, "list vaults").await?;
            }
        }
        Ok(())
    }

    fn hashicorp_base(&self) -> anyhow::Result<url::Url> { endpoint(self.setting("url")?) }
    fn namespaced(&self, mut headers: Vec<KeyValue>) -> Vec<KeyValue> {
        headers.push(KeyValue::new("X-Vault-Request", "true"));
        if let Some(n) = self.option("namespace") { headers.push(KeyValue::new("X-Vault-Namespace", n)); }
        headers
    }
    /// Headers that authenticate later calls.
    async fn hashicorp_login(&mut self) -> anyhow::Result<Vec<KeyValue>> {
        let method = self.option("auth").unwrap_or("token");
        let login = match method {
            "token" => None,
            "approle" => Some((vec!["v1", "auth", self.option("approle_mount").unwrap_or("approle"), "login"], json!({ "role_id": self.credential("role_id")?, "secret_id": self.credential("secret_id")? }))),
            "ldap" => Some((vec!["v1", "auth", self.option("ldap_mount").unwrap_or("ldap"), "login", self.credential("username")?], json!({ "password": self.credential("password")? }))),
            m => bail!("unknown sign-in method '{m}' (token, approle or ldap)"),
        };
        let token = match login {
            None => self.credential("token")?.to_owned(),
            Some((segments, body)) => {
                let url = join(&self.hashicorp_base()?, &segments)?;
                let v = self.post(url, self.namespaced(vec![]), Some(("application/json", body.to_string())), "sign-in").await?;
                v.pointer("/auth/client_token").and_then(Value::as_str).context("sign-in: the answer holds no token")?.to_owned()
            }
        };
        self.token = Some(token.clone());
        Ok(self.namespaced(vec![KeyValue::new("X-Vault-Token", token)]))
    }
    async fn hashicorp_read(&mut self, path: &str) -> anyhow::Result<Value> {
        let headers = self.hashicorp_login().await?;
        let v2 = match self.option("kv_version").unwrap_or("2") { "2" => true, "1" => false, v => bail!("unknown KV version '{v}' (1 or 2)") };
        let mut segments = vec!["v1"];
        segments.extend(parts(self.option("mount").unwrap_or("secret")));
        if v2 { segments.push("data"); }
        segments.extend(parts(path));
        let v = self.get(join(&self.hashicorp_base()?, &segments)?, headers, "read").await?;
        v.pointer(if v2 { "/data/data" } else { "/data" }).filter(|d| d.is_object()).cloned().context("read: the answer holds no data (check the KV version)")
    }

    /// Region and signing parameters from the vault entry or a profile in `~/.aws`.
    fn aws_keys(&self) -> anyhow::Result<(String, indexmap::IndexMap<String, String>)> {
        let mut region = self.option("region").map(str::to_owned);
        let (access, secret, token) = match self.option("profile") {
            Some(profile) if self.credential.get("access_key_id").is_none() => {
                let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(std::path::PathBuf::from).unwrap_or_default();
                let file = |key: &str, name: &str| self.option(key).map_or_else(|| home.join(".aws").join(name), Into::into);
                let keys = ini_section(&std::fs::read_to_string(file("credentials_file", "credentials")).context("cannot read the AWS credentials file")?, profile);
                if region.is_none() {
                    let section = if profile == "default" { profile.to_owned() } else { format!("profile {profile}") };
                    region = std::fs::read_to_string(file("config_file", "config")).ok().and_then(|t| ini_section(&t, &section).shift_remove("region"));
                }
                let get = |k: &str| keys.get(k).cloned();
                let missing = || format!("AWS profile '{profile}' has no access key in the credentials file (SSO and assume-role profiles are not supported)");
                (get("aws_access_key_id").with_context(missing)?, get("aws_secret_access_key").with_context(missing)?, get("aws_session_token").unwrap_or_default())
            }
            _ => (self.credential("access_key_id")?.to_owned(), self.credential("secret_access_key")?.to_owned(), self.credential.get("session_token").map(text).unwrap_or_default()),
        };
        let region = region.context("the setting 'region' is missing")?;
        ensure!(region.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'), "the setting 'region' is not a region name");
        let params = [("accessKey", access), ("secretKey", secret), ("sessionToken", token), ("region", region.clone()), ("service", "secretsmanager".into())];
        Ok((region, params.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()))
    }
    async fn aws(&mut self, action: &str, body: Value) -> anyhow::Result<Value> {
        let (region, params) = self.aws_keys()?;
        self.token = params.get("secretKey").cloned();
        let url = match self.option("endpoint") { Some(e) => endpoint(e)?, None => endpoint(&format!("https://secretsmanager.{region}.amazonaws.com/"))? };
        let headers = vec![KeyValue::new("X-Amz-Target", format!("secretsmanager.{action}"))];
        self.call(Call { method: "POST", url, headers, body: Some(("application/x-amz-json-1.1", body.to_string())), auth: Auth::AwsV4 { params }, step: action }).await
    }

    async fn bearer(&mut self, url: url::Url, fields: &[(&str, &str)]) -> anyhow::Result<KeyValue> {
        let v = self.post(url, vec![], form(fields), "sign-in").await?;
        let token = v.get("access_token").and_then(Value::as_str).context("sign-in: the answer holds no access token")?.to_owned();
        self.token = Some(token.clone());
        Ok(KeyValue::new("Authorization", format!("Bearer {token}")))
    }
    async fn azure_login(&mut self) -> anyhow::Result<KeyValue> {
        let login = endpoint(self.option("login_url").unwrap_or("https://login.microsoftonline.com"))?;
        let url = join(&login, &[self.setting("tenant_id")?, "oauth2", "v2.0", "token"])?;
        let (id, secret) = (self.setting("client_id")?.to_owned(), self.credential("client_secret")?.to_owned());
        self.bearer(url, &[("grant_type", "client_credentials"), ("client_id", &id), ("client_secret", &secret), ("scope", "https://vault.azure.net/.default")]).await
    }

    async fn gcp_login(&mut self) -> anyhow::Result<KeyValue> {
        let email = self.credential("client_email")?;
        let token_uri = self.credential.get("token_uri").and_then(Value::as_str).unwrap_or("https://oauth2.googleapis.com/token").to_owned();
        let url = endpoint(&token_uri)?;
        let key = jsonwebtoken::EncodingKey::from_rsa_pem(self.credential("private_key")?.as_bytes()).map_err(|_| anyhow!("the private key in the vault entry is not a valid RSA PEM key"))?;
        let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256);
        header.kid = self.credential.get("private_key_id").and_then(Value::as_str).map(str::to_owned);
        let now = chrono::Utc::now().timestamp();
        let claims = json!({ "iss": email, "scope": "https://www.googleapis.com/auth/cloud-platform", "aud": token_uri, "iat": now, "exp": now + 3600 });
        let assertion = jsonwebtoken::encode(&header, &claims, &key).map_err(|_| anyhow!("signing the sign-in token failed"))?;
        self.bearer(url, &[("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", &assertion)]).await
    }
    fn gcp_target(&self) -> anyhow::Result<(String, url::Url)> {
        let project = match self.option("project_id") { Some(p) => p.to_owned(), None => self.credential("project_id")?.to_owned() };
        Ok((project, endpoint(self.option("endpoint").unwrap_or("https://secretmanager.googleapis.com"))?))
    }

    fn onepassword(&mut self) -> anyhow::Result<(url::Url, Vec<KeyValue>)> {
        let token = self.credential("token")?.to_owned();
        ensure!(!token.starts_with("ops_"), "this is a service-account token, which only 1Password's own SDK accepts; use a Connect server token");
        let base = endpoint(self.setting("url").context("a 1Password Connect server address is required")?)?;
        self.token = Some(token.clone());
        Ok((base, vec![KeyValue::new("Authorization", format!("Bearer {token}"))]))
    }
    /// `<vault>/<item>`, both by name.
    async fn onepassword_read(&mut self, path: &str) -> anyhow::Result<Value> {
        let (vault, item) = path.split_once('/').context("a 1Password path is '<vault>/<item>'")?;
        let (base, headers) = self.onepassword()?;
        let find = |mut url: url::Url, attribute: &str, value: &str| {
            let quoted = value.replace('\\', "\\\\").replace('"', "\\\"");
            url.query_pairs_mut().append_pair("filter", &format!("{attribute} eq \"{quoted}\""));
            url
        };
        let first = |v: Value, what: &str| v.pointer("/0/id").and_then(Value::as_str).map(str::to_owned).with_context(|| format!("no {what} of that name"));
        let vault_id = first(self.get(find(join(&base, &["v1", "vaults"])?, "name", vault), headers.clone(), "find vault").await?, "vault")?;
        let items = join(&base, &["v1", "vaults", &vault_id, "items"])?;
        let item_id = first(self.get(find(items, "title", item), headers.clone(), "find item").await?, "item")?;
        let v = self.get(join(&base, &["v1", "vaults", &vault_id, "items", &item_id])?, headers, "read").await?;
        let fields = v.get("fields").and_then(Value::as_array).context("read: the item has no fields")?;
        let mut out = serde_json::Map::new();
        for f in fields {
            let Some(value) = f.get("value") else { continue };
            for key in ["id", "label"] {
                if let Some(k) = f.get(key).and_then(Value::as_str).filter(|k| !k.is_empty()) { out.entry(k).or_insert_with(|| value.clone()); }
            }
        }
        Ok(Value::Object(out))
    }
}

fn ini_section(text: &str, name: &str) -> indexmap::IndexMap<String, String> {
    let mut inside = false;
    let mut out = indexmap::IndexMap::new();
    for line in text.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) { inside = section.trim() == name; }
        else if inside && !line.starts_with(['#', ';']) && let Some((k, v)) = line.split_once('=') { out.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned()); }
    }
    out
}
