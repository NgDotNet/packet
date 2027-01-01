# Protocol options

`Request.options` holds optional string values for session protocols. Keys are dotted.

| Area | Keys |
|---|---|
| Connection | `reconnect.attempts`, `reconnect.delay_ms`, `handshake_timeout_ms`, `max_message_bytes` |
| MQTT will | `mqtt.will.topic`, `mqtt.will.payload`, `mqtt.will.qos`, `mqtt.will.retain` |
| MQTT 5 | `mqtt.session_expiry`, `mqtt.content_type`, `mqtt.response_topic`, `mqtt.message_expiry`, `mqtt.payload_format`, `mqtt.user_properties` (JSON) |
| gRPC | `grpc.server_name`, `grpc.include_defaults`, `grpc.max_message_mb` |
| Kafka | `kafka.mode`, `kafka.security.protocol`, `kafka.sasl.mechanism`, `kafka.compression.type`, `kafka.auto.offset.reset`, `kafka.acks` |
| AI | `ai.stream`, `ai.top_p`, `ai.top_k`, `ai.seed`, `ai.json`, `ai.tools` (JSON) |

- `reconnect.*` (default 0 attempts, 5000 ms) and `max_message_bytes` (0 = unlimited) apply to WebSocket, Socket.IO and MQTT. A 1000 close or a Socket.IO server disconnect is not retried.
- `handshake_timeout_ms` (0 = none) applies to all session protocols except MCP and AI, which use the request timeout.
- MQTT publish properties apply to every publish.
- `kafka.<name>` overrides the parameter `<name>`. `acks` values other than `all` only produce a notice.
- `grpc.include_defaults` defaults to true. `ai.tools` is not implemented and produces a notice.
