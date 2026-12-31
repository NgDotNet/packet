use super::{Field, FieldKind, FieldKind::*};

const fn f(key: &'static str, label: &'static str, kind: FieldKind, default: &'static str) -> Field { Field { key, label, kind, default, advanced: false } }
const fn a(key: &'static str, label: &'static str, kind: FieldKind, default: &'static str) -> Field { Field { key, label, kind, default, advanced: true } }

const DIGEST: &[Field] = &[
    f("username", "Username", Text, ""), f("password", "Password", Secret, ""),
    a("disableRetryRequest", "Disable retrying the request", Bool, "false"),
    a("realm", "Realm", Text, ""), a("nonce", "Nonce", Text, ""),
    a("algorithm", "Algorithm", Choice(&["MD5", "MD5-sess", "SHA-256", "SHA-256-sess", "SHA-512-256", "SHA-512-256-sess"]), "MD5"),
    a("qop", "qop", Choice(&["", "auth", "auth-int"]), ""), a("nonceCount", "Nonce count", Text, ""),
    a("clientNonce", "Client nonce", Text, ""), a("opaque", "Opaque", Text, ""),
];
const OAUTH1: &[Field] = &[
    f("signatureMethod", "Signature method", Choice(&["HMAC-SHA1", "HMAC-SHA256", "HMAC-SHA512", "RSA-SHA1", "RSA-SHA256", "RSA-SHA512", "PLAINTEXT"]), "HMAC-SHA1"),
    f("consumerKey", "Consumer key", Text, ""), f("consumerSecret", "Consumer secret", Secret, ""),
    f("token", "Access token", Text, ""), f("tokenSecret", "Token secret", Secret, ""),
    f("privateKey", "Private key (RSA, PEM)", Multiline, ""),
    f("addParamsToHeader", "Send in request headers (else body or query)", Bool, "true"),
    a("callback", "Callback URL", Text, ""), a("verifier", "Verifier", Text, ""),
    a("timestamp", "Timestamp", Text, ""), a("nonce", "Nonce", Text, ""), a("version", "Version", Text, "1.0"), a("realm", "Realm", Text, ""),
    a("includeBodyHash", "Include body hash", Bool, "false"),
    a("addEmptyParamsToSign", "Add empty parameters to signature", Bool, "false"),
    a("disableHeaderEncoding", "Do not encode header values", Bool, "false"),
];
const HAWK: &[Field] = &[
    f("authId", "Hawk auth ID", Text, ""), f("authKey", "Hawk auth key", Secret, ""),
    f("algorithm", "Algorithm", Choice(&["sha256", "sha1"]), "sha256"),
    a("user", "User", Text, ""), a("nonce", "Nonce", Text, ""), a("extraData", "Ext", Text, ""), a("app", "App", Text, ""),
    a("delegation", "Dlg", Text, ""), a("timestamp", "Timestamp", Text, ""), a("includePayloadHash", "Include payload hash", Bool, "false"),
];
const AWS: &[Field] = &[
    f("accessKey", "Access key", Text, ""), f("secretKey", "Secret key", Secret, ""),
    f("addAuthDataToQuery", "Add auth data to query (presigned)", Bool, "false"),
    a("region", "Region", Text, "us-east-1"), a("service", "Service name", Text, "execute-api"), a("sessionToken", "Session token", Secret, ""),
];
const NTLM: &[Field] = &[
    f("username", "Username", Text, ""), f("password", "Password", Secret, ""),
    a("disableRetryRequest", "Disable retrying the request", Bool, "false"),
    a("domain", "Domain", Text, ""), a("workstation", "Workstation", Text, ""),
];
const EDGEGRID: &[Field] = &[
    f("accessToken", "Access token", Secret, ""), f("clientToken", "Client token", Secret, ""), f("clientSecret", "Client secret", Secret, ""),
    a("baseURL", "Base URL", Text, ""), a("nonce", "Nonce", Text, ""), a("timestamp", "Timestamp", Text, ""),
    a("headersToSign", "Headers to sign", Text, ""), a("maxBodySize", "Max body size", Text, "131072"),
];
const ASAP: &[Field] = &[
    f("alg", "Algorithm", Choice(&["RS256", "RS384", "RS512", "PS256", "PS384", "PS512", "ES256", "ES384"]), "RS256"),
    f("iss", "Issuer", Text, ""), f("aud", "Audience", Text, ""), f("kid", "Key ID", Text, ""), f("privateKey", "Private key", Multiline, ""),
    a("sub", "Subject", Text, ""), a("jti", "JWT ID", Text, ""), a("exp", "Expiry (seconds)", Text, "3600"), a("claims", "Additional claims (JSON)", Multiline, ""),
];
const JWT: &[Field] = &[
    f("addTokenTo", "Add token to", Choice(&["header", "query"]), "header"),
    f("algorithm", "Algorithm", Choice(&["HS256", "HS384", "HS512", "RS256", "RS384", "RS512", "PS256", "PS384", "PS512", "ES256", "ES384", "EdDSA"]), "HS256"),
    f("secret", "Secret", Secret, ""), a("isSecretBase64Encoded", "Secret is Base64 encoded", Bool, "false"),
    f("privateKey", "Private key (PEM, asymmetric algorithms)", Multiline, ""),
    f("payload", "Payload (JSON)", Multiline, "{}"), a("header", "Headers (JSON)", Multiline, "{}"),
    a("headerPrefix", "Header prefix", Text, "Bearer"), a("queryParamKey", "Query parameter name", Text, "token"),
];

/// UI description of the `params` for map-based auth types: digest, oauth1, hawk, awsv4, ntlm, edgegrid, asap, jwt.
pub fn fields(auth_type: &str) -> &'static [Field] {
    match auth_type {
        "digest" => DIGEST, "oauth1" => OAUTH1, "hawk" => HAWK, "awsv4" => AWS, "ntlm" => NTLM,
        "edgegrid" => EDGEGRID, "asap" => ASAP, "jwt" => JWT,
        _ => &[],
    }
}
