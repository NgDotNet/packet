# Conventions beyond the type signatures (for GUI/engine agents)
Session event labels (StreamMsg.label):
- gRPC: `metadata` / `trailers` (values in meta); messages carry the method name. EndStream half-closes.
- AI: `delta`, `thinking`, then a final `message`; token usage in meta.
- MCP: label = JSON-RPC method; tools/prompts/resources lists arrive as Received after connect. A non-empty request method is sent on connect. Answer server sampling/elicitation with Send label `respond:<id>` or `reject:<id>`. stdio env = leading KEY=value words in `command`.
- GraphQL subscriptions: proto::connect with Protocol::Http.
Known gaps: no .proto from URL, no AI tools/attachments, Bedrock needs a Bedrock API key.
- WebSocket Send label: text|binary|hex|base64|ping. Socket.IO Send: label=event, text=JSON array of args or one value; empty listen = all events. MQTT Send: label=topic (empty = publish_topic).
## Request.options (added after wave 1; all optional strings)
reconnect.attempts, reconnect.delay_ms, handshake_timeout_ms, max_message_bytes; mqtt.will.{topic,payload,qos,retain}, mqtt.{session_expiry,content_type,response_topic,message_expiry,payload_format,user_properties(JSON)}; grpc.server_name, grpc.include_defaults, grpc.max_message_mb; kafka.{mode,security.protocol,sasl.mechanism,compression.type,auto.offset.reset,acks}; ai.{stream,top_p,top_k,seed,json,tools(JSON)}
How proto reads them:
- reconnect.* (default 0 attempts, 5000 ms) and max_message_bytes (0 = unlimited): WebSocket, Socket.IO, MQTT. A 1000 close or Socket.IO server disconnect is not retried.
- handshake_timeout_ms (0 = none): all session protocols except MCP/AI, which use the request timeout.
- mqtt.* other than will.* need MQTT 5; publish properties apply to every publish.
- kafka.<name> beats the param <name>; acks other than all only produces a notice (library always uses all).
- grpc.include_defaults defaults to true. ai.tools is not implemented (notice only).
- Proxy: AppSettings.proxy applies to ws/socket.io/mqtt/grpc/mcp/ai/GraphQL subscriptions (CONNECT or SOCKS), not Kafka. proto compiles net/src/http/proxy.rs directly via #[path]: keep that file free of `super::` imports.
## Data
data::export_with(ExportOptions{guard_formulas}); statements without columns return one `rows_affected` row; blobs are `base64:…`; file sources are in-memory copies.
## Net
auth::apply_with_body for OAuth1 body params; id header is `Packet-Token`; empty working_dir = no file restriction; send_streaming needs a Tokio runtime.
