//! Queries against the configured data sources.
use super::*;

impl Engine {
    /// `dataset` is a source id or name. `{{vault:…}}` in its URL is resolved only here, honouring secret domains.
    pub async fn query_dataset(&self, dataset: &str, q: &packet_data::Query) -> anyhow::Result<packet_data::Table> {
        let mut source = self.datasets.iter().find(|s| s.id == dataset).or_else(|| self.datasets.iter().find(|s| s.name == dataset))
            .ok_or_else(|| anyhow::anyhow!("no dataset '{dataset}'"))?.clone();
        let secrets = if source.url.contains("{{vault:") {
            let host = url::Url::parse(&source.url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
            self.vault_for(&host)
        } else {
            Default::default()
        };
        source.url = Scopes { vault: secrets.clone(), ..Default::default() }.resolve(&source.url);
        anyhow::ensure!(!source.url.contains("{{vault:"), "dataset '{dataset}' needs a vault secret that is locked or not allowed for its host");
        packet_data::query(&[source], q).await.map_err(|e| {
            let message = secrets.values().filter(|v| v.len() >= 4).fold(format!("{e:#}"), |m, v| m.replace(v.as_str(), "***"));
            anyhow::anyhow!(message)
        })
    }
}
