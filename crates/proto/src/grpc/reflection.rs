//! grpc.reflection.v1 / v1alpha client (both share the same wire messages).
use super::channel::Channel;
use super::codec::ProstCodec;
use anyhow::{Context, bail};
use prost_reflect::DescriptorPool;
use prost_types::FileDescriptorProto;
use std::collections::{HashMap, HashSet};
use tonic::Status;
use tonic::metadata::MetadataMap;

pub mod wire {
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Request {
        #[prost(string, tag = "1")] pub host: String,
        #[prost(oneof = "Query", tags = "3, 4, 7")] pub query: Option<Query>,
    }
    #[derive(Clone, PartialEq, prost::Oneof)]
    pub enum Query {
        #[prost(string, tag = "3")] FileByFilename(String),
        #[prost(string, tag = "4")] FileContainingSymbol(String),
        #[prost(string, tag = "7")] ListServices(String),
    }
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Response {
        #[prost(oneof = "Answer", tags = "4, 6, 7")] pub answer: Option<Answer>,
    }
    #[derive(Clone, PartialEq, prost::Oneof)]
    pub enum Answer {
        #[prost(message, tag = "4")] Files(Files),
        #[prost(message, tag = "6")] Services(Services),
        #[prost(message, tag = "7")] Error(Error),
    }
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Files { #[prost(bytes = "vec", repeated, tag = "1")] pub file_descriptor_proto: Vec<Vec<u8>> }
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Services { #[prost(message, repeated, tag = "1")] pub service: Vec<Service> }
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Service { #[prost(string, tag = "1")] pub name: String }
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Error {
        #[prost(int32, tag = "1")] pub code: i32,
        #[prost(string, tag = "2")] pub message: String,
    }
}
use wire::{Answer, Query};

struct Stream {
    tx: tokio::sync::mpsc::UnboundedSender<wire::Request>,
    rx: tonic::Streaming<wire::Response>,
}

impl Stream {
    async fn open(channel: &Channel, version: &str, meta: &MetadataMap, first: Query) -> Result<(Self, Answer), Status> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let _ = tx.send(wire::Request { host: String::new(), query: Some(first) });
        let mut request = tonic::Request::new(futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|m| (m, rx)) }));
        *request.metadata_mut() = meta.clone();
        let path = format!("{}/grpc.reflection.{version}.ServerReflection/ServerReflectionInfo", channel.prefix)
            .parse().map_err(|_| Status::internal("bad reflection path"))?;
        let mut client = channel.client(None);
        client.ready().await.map_err(|e| Status::unavailable(e.to_string()))?;
        let rx = client.streaming(request, path, ProstCodec::<wire::Request, wire::Response>::default()).await?.into_inner();
        let mut stream = Stream { tx, rx };
        let answer = stream.answer().await?;
        Ok((stream, answer))
    }

    async fn answer(&mut self) -> Result<Answer, Status> {
        self.rx.message().await?.and_then(|r| r.answer).ok_or_else(|| Status::internal("reflection stream ended early"))
    }

    async fn ask(&mut self, q: Query) -> Result<Answer, Status> {
        self.tx.send(wire::Request { host: String::new(), query: Some(q) }).map_err(|_| Status::internal("reflection stream closed"))?;
        self.answer().await
    }
}

fn failure(s: Status) -> anyhow::Error {
    anyhow::anyhow!("server reflection failed: {} {}", super::status_name(s.code()), s.message())
}

fn collect(answer: Answer, files: &mut HashMap<String, FileDescriptorProto>) -> anyhow::Result<()> {
    match answer {
        Answer::Files(f) => {
            for bytes in f.file_descriptor_proto {
                let file = <FileDescriptorProto as prost::Message>::decode(bytes.as_slice()).context("invalid file descriptor from server")?;
                files.entry(file.name().to_string()).or_insert(file);
            }
            Ok(())
        }
        Answer::Error(e) => bail!("server reflection error {}: {}", e.code, e.message),
        Answer::Services(_) => bail!("unexpected reflection answer"),
    }
}

pub async fn load(channel: &Channel, meta: &MetadataMap) -> anyhow::Result<DescriptorPool> {
    let list = Query::ListServices("*".into());
    let (mut stream, answer) = match Stream::open(channel, "v1", meta, list.clone()).await {
        Err(s) if s.code() == tonic::Code::Unimplemented => Stream::open(channel, "v1alpha", meta, list).await.map_err(failure)?,
        other => other.map_err(failure)?,
    };
    let services = match answer {
        Answer::Services(s) => s.service,
        Answer::Error(e) => bail!("server reflection error {}: {}", e.code, e.message),
        Answer::Files(_) => bail!("unexpected reflection answer"),
    };
    let mut files = HashMap::new();
    for s in services.iter().filter(|s| !s.name.starts_with("grpc.reflection.")) {
        collect(stream.ask(Query::FileContainingSymbol(s.name.clone())).await.map_err(failure)?, &mut files)?;
    }
    // fetch whatever imports the server did not volunteer
    let well_known = DescriptorPool::global();
    let mut asked = HashSet::new();
    loop {
        let missing: Vec<String> = files.values().flat_map(|f| &f.dependency)
            .filter(|d| !files.contains_key(*d) && !asked.contains(*d)).cloned().collect();
        if missing.is_empty() { break; }
        for name in missing {
            if !asked.insert(name.clone()) || files.contains_key(&name) { continue; }
            match well_known.get_file_by_name(&name) {
                Some(f) => { files.insert(name, f.file_descriptor_proto().clone()); }
                None => collect(stream.ask(Query::FileByFilename(name)).await.map_err(failure)?, &mut files)?,
            }
        }
    }
    let mut pool = DescriptorPool::new();
    pool.add_file_descriptor_protos(files.into_values()).context("server returned an inconsistent schema")?;
    Ok(pool)
}
