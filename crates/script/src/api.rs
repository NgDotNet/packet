//! Members of the script API, for editor completion. A test checks that each one exists in the sandbox.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApiItem { pub name: &'static str, /** empty for properties */ pub signature: &'static str }

macro_rules! api {
    ($($name:literal $sig:literal)*) => { &[$(ApiItem { name: $name, signature: $sig }),*] };
}

pub fn api() -> &'static [ApiItem] {
    api![
        "pm.info.eventName" "" "pm.info.iteration" "" "pm.info.iterationCount" "" "pm.info.requestName" "" "pm.info.requestId" ""
        "pm.variables.get" "(name)" "pm.variables.set" "(name, value)" "pm.variables.has" "(name)" "pm.variables.unset" "(name)" "pm.variables.clear" "()" "pm.variables.toObject" "()" "pm.variables.replaceIn" "(template)"
        "pm.environment.name" "" "pm.environment.get" "(name)" "pm.environment.set" "(name, value)" "pm.environment.has" "(name)" "pm.environment.unset" "(name)" "pm.environment.clear" "()" "pm.environment.toObject" "()" "pm.environment.replaceIn" "(template)"
        "pm.collectionVariables.get" "(name)" "pm.collectionVariables.set" "(name, value)" "pm.collectionVariables.has" "(name)" "pm.collectionVariables.unset" "(name)" "pm.collectionVariables.clear" "()" "pm.collectionVariables.toObject" "()" "pm.collectionVariables.replaceIn" "(template)"
        "pm.globals.get" "(name)" "pm.globals.set" "(name, value)" "pm.globals.has" "(name)" "pm.globals.unset" "(name)" "pm.globals.clear" "()" "pm.globals.toObject" "()" "pm.globals.replaceIn" "(template)"
        "pm.iterationData.get" "(name)" "pm.iterationData.has" "(name)" "pm.iterationData.toObject" "()"
        "pm.processEnv.get" "(name)" "pm.processEnv.has" "(name)"
        "pm.request.id" "" "pm.request.name" "" "pm.request.method" "" "pm.request.url" "" "pm.request.headers" "" "pm.request.body" "" "pm.request.auth" ""
        "pm.request.addHeader" "({ key, value })" "pm.request.removeHeader" "(name)" "pm.request.upsertHeader" "({ key, value })" "pm.request.addQueryParams" "(params)" "pm.request.removeQueryParams" "(names)" "pm.request.getHeaders" "()" "pm.request.to" ""
        "pm.response.code" "" "pm.response.status" "" "pm.response.headers" "" "pm.response.responseTime" "" "pm.response.responseSize" "" "pm.response.cookies" ""
        "pm.response.text" "()" "pm.response.json" "()" "pm.response.reason" "()" "pm.response.size" "()" "pm.response.mime" "()" "pm.response.dataURI" "()" "pm.response.to" ""
        "pm.cookies.get" "(name)" "pm.cookies.has" "(name)" "pm.cookies.one" "(name)" "pm.cookies.toObject" "()" "pm.cookies.all" "()" "pm.cookies.count" "()" "pm.cookies.each" "(fn)" "pm.cookies.jar" "()"
        "pm.execution.location" "" "pm.execution.setNextRequest" "(nameOrId)" "pm.execution.runRequest" "(id)" "pm.execution.skipRequest" "()" "pm.execution.stopRun" "()"
        "pm.test" "(name, fn)" "pm.test.skip" "(name)" "pm.test.index" "()"
        "pm.expect" "(value)" "pm.require" "(name)" "pm.setNextRequest" "(nameOrId)" "pm.sendRequest" "(request, callback?)"
        "pm.visualizer.set" "(template, data, options?)" "pm.visualizer.clear" "()"
        "pm.vault.get" "(key)" "pm.vault.set" "(key, value)" "pm.vault.unset" "(key)"
        "pm.datasets" "(id)"
        "pm.message.data" "" "pm.message.text" "()" "pm.message.json" "()"
    ]
}
