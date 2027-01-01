//! Named mock servers of a workspace, kept in `<workspace>/mock-servers.json`
//! (`mocks.json` holds the per-collection options of the app).
use super::*;
use packet_core::store::{Workspace, write_atomic};
use std::path::Path;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Definition { pub id: Id, pub name: String, /** replaces `options.port`; 0 = any free port */ pub port: u16, pub source: Source, pub options: Options }
impl Default for Definition { fn default() -> Self { Self { id: new_id(), name: "Mock".into(), port: 4000, source: Source::default(), options: Options::default() } } }

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Source {
    /** saved examples of a workspace collection (id or name) */ Collection { id: Id },
    /** responses built from an OpenAPI or Swagger file; relative paths start at the workspace */ OpenApi { path: String },
    Routes { routes: Vec<ManualRoute> },
}
impl Default for Source { fn default() -> Self { Self::Routes { routes: vec![] } } }

/// A hand-made route. `path` may hold `:name` or `{name}` segments.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ManualRoute { pub method: String, pub path: String, pub responses: Vec<Example> }

pub fn load(workspace: &Path) -> anyhow::Result<Vec<Definition>> {
    let path = workspace.join("mock-servers.json");
    if !path.exists() { return Ok(vec![]); }
    serde_json::from_slice(&std::fs::read(&path)?).map_err(|e| anyhow::anyhow!("{} is damaged: {e}", path.display()))
}
pub fn save(workspace: &Path, mocks: &[Definition]) -> anyhow::Result<()> {
    write_atomic(&workspace.join("mock-servers.json"), &serde_json::to_vec_pretty(mocks)?)
}

/// A collection made of the examples an OpenAPI or Swagger document describes.
pub fn from_openapi(file_name: &str, text: &str) -> anyhow::Result<Collection> {
    let imported = packet_convert::import::openapi_with(file_name, text, &Default::default())?;
    imported.collections.into_iter().next().ok_or_else(|| anyhow::anyhow!("'{file_name}' describes no operations"))
}

/// Starts one named mock. `workspace_dir` anchors relative specification paths.
pub async fn start_definition(d: &Definition, workspace_dir: &Path, ws: &Workspace, tx: Events<Hit>, cancel: CancellationToken) -> anyhow::Result<std::net::SocketAddr> {
    let options = Options { port: d.port, ..d.options.clone() };
    match &d.source {
        Source::Collection { id } => {
            let c = ws.collections.iter().find(|c| &c.id == id || &c.name == id).ok_or_else(|| anyhow::anyhow!("mock '{}': its collection no longer exists", d.name))?;
            start(c.clone(), crate::scopes_for(ws, Some(c)), options, tx, cancel).await
        }
        Source::OpenApi { path } => {
            let file = workspace_dir.join(path);
            let text = std::fs::read_to_string(&file).map_err(|e| anyhow::anyhow!("mock '{}': cannot read '{}': {e}", d.name, file.display()))?;
            let c = from_openapi(path, &text)?;
            let scopes = crate::scopes_for(ws, Some(&c));
            start(c, scopes, options, tx, cancel).await
        }
        Source::Routes { routes } => {
            let mut out = vec![];
            for r in routes {
                anyhow::ensure!(!r.method.trim().is_empty() && !r.path.trim().is_empty(), "mock '{}': every route needs a method and a path", d.name);
                for example in &r.responses {
                    let (segments, query) = split_url(&format!("/{}", r.path.trim_start_matches('/')));
                    out.push(Route { method: r.method.clone(), segments, query, headers: vec![], name: example.name.clone(), example: example.clone() });
                }
            }
            serve(out, crate::scopes_for(ws, None), options, tx, cancel, &d.name).await
        }
    }
}
