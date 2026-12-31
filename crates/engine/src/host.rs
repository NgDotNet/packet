//! What scripts may call back into.
use super::*;
use packet_script::{Host, Info};
use futures_util::future::BoxFuture;

pub(crate) struct ScriptHost {
    pub engine: Engine, pub ws: Arc<Workspace>, pub scopes: Scopes, pub info: Info, pub cancel: CancellationToken, pub depth: u8,
    /** host of the request being scripted; limits which vault entries are readable */ pub request_host: String,
}

impl ScriptHost {
    fn allowed_url(&self, url: &str) -> anyhow::Result<url::Url> {
        let u = url::Url::parse(url)?;
        let host = u.host_str().unwrap_or_default();
        let ok = self.engine.client.settings.cookie_script_domains.iter().any(|d| host.eq_ignore_ascii_case(d) || host.ends_with(&format!(".{}", d.trim_start_matches('.'))));
        anyhow::ensure!(ok, "cookie access for '{host}' is not allowed; add it to the script cookie domains");
        Ok(u)
    }
}

impl Host for ScriptHost {
    fn send_request(&self, req: Request) -> BoxFuture<'static, anyhow::Result<Response>> {
        let engine = self.engine.clone();
        let mut scopes = self.scopes.clone();
        let cancel = self.cancel.clone();
        Box::pin(async move {
            scopes.vault = engine.vault_for(&prepare::host_of(&req.url, &scopes));
            let req: Request = scopes.resolve_all(&req)?;
            let auth = if req.auth == Auth::Inherit { Auth::None } else { req.auth.clone() };
            let settings = req.settings.over(&engine.client.settings.request);
            engine.client.send(&req, &auth, &settings, cancel).await
        })
    }
    fn run_request(&self, id: String) -> BoxFuture<'static, anyhow::Result<Response>> {
        let located = self.ws.collections.iter().find_map(|c| c.locate(&id).map(|l| (c, l)));
        let Some((collection, located)) = located else {
            return Box::pin(async move { anyhow::bail!("no request with id '{id}'") });
        };
        if self.depth >= 3 {
            return Box::pin(async { anyhow::bail!("runRequest nested too deeply") });
        }
        let mut scopes = self.scopes.clone();
        scopes.collection = vars::to_map(&collection.variables);
        let fut = send::send(self.engine.clone(), located, scopes, self.info.clone(), self.ws.clone(), self.cancel.clone(), self.depth + 1);
        Box::pin(async move {
            let r = fut.await;
            r.response.ok_or_else(|| anyhow::anyhow!(r.error.unwrap_or_else(|| "request was skipped".into())))
        })
    }
    fn dataset_query(&self, dataset: String, sql: String, params: Vec<serde_json::Value>) -> BoxFuture<'static, anyhow::Result<(Vec<String>, Vec<Vec<serde_json::Value>>)>> {
        let engine = self.engine.clone();
        Box::pin(async move {
            let q = packet_data::Query { sql, params, ..Default::default() };
            let t = engine.query_dataset(&dataset, &q).await?;
            Ok((t.columns, t.rows))
        })
    }
    fn cookies(&self, url: &str) -> anyhow::Result<Vec<Cookie>> { Ok(self.engine.client.jar.for_url(&self.allowed_url(url)?)) }
    fn set_cookie(&self, url: &str, set_cookie: &str) -> anyhow::Result<()> {
        let u = self.allowed_url(url)?;
        self.engine.client.jar.store(&u, set_cookie).ok_or_else(|| anyhow::anyhow!("cookie rejected"))?;
        Ok(())
    }
    fn delete_cookie(&self, url: &str, name: Option<&str>) -> anyhow::Result<()> {
        let u = self.allowed_url(url)?;
        let doomed = self.engine.client.jar.for_url(&u);
        self.engine.client.jar.0.write().retain(|c| !doomed.iter().any(|d| d.name == c.name && d.domain == c.domain && d.path == c.path && name.is_none_or(|n| n == c.name)));
        Ok(())
    }
    fn vault_get(&self, key: &str) -> anyhow::Result<Option<String>> {
        anyhow::ensure!(self.engine.vault.lock().is_some(), "the vault is locked");
        Ok(self.engine.vault_for(&self.request_host).get(key).cloned())
    }
    fn vault_set(&self, key: &str, value: Option<&str>) -> anyhow::Result<()> {
        anyhow::ensure!(!key.starts_with("ai:"), "AI provider keys are not accessible to scripts");
        let visible = self.engine.vault_for(&self.request_host).contains_key(key);
        let mut guard = self.engine.vault.lock();
        let vault = guard.as_mut().ok_or_else(|| anyhow::anyhow!("the vault is locked"))?;
        let existing = vault.secrets.iter().position(|s| s.name == key);
        anyhow::ensure!(existing.is_none() || visible, "secret '{key}' is not available for this host");
        match (existing, value) {
            (Some(i), Some(v)) => vault.secrets[i].value = v.to_owned(),
            (Some(i), None) => { vault.secrets.remove(i); }
            (None, Some(v)) => vault.secrets.push(vault::Secret { name: key.to_owned(), value: v.to_owned(), domains: vec![], enabled: true }),
            (None, None) => return Ok(()),
        }
        vault.save()
    }
}
