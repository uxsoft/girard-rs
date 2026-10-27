use super::*;

impl Driver {
    pub(super) fn respond(&mut self, request_id: &str, decision: PermissionDecision) {
        let Some((id, options)) = self.pending.remove(request_id) else {
            return;
        };
        let pick = |kinds: &[&str]| option_id(&options, kinds);
        let (option, cancel) = match &decision {
            PermissionDecision::Allow { .. } => (pick(&["allow_once", "allow_always"]), false),
            PermissionDecision::AllowAlways { .. } => {
                (pick(&["allow_always", "allow_once"]), false)
            }
            PermissionDecision::Deny { interrupt, .. } => {
                (pick(&["reject_once", "reject_always"]), *interrupt)
            }
        };
        let outcome = match option {
            Some(id) => json!({"outcome": "selected", "optionId": id}),
            None => json!({"outcome": "cancelled"}),
        };
        self.rpc.respond(id, json!({"outcome": outcome}));
        if cancel {
            self.rpc
                .notify("session/cancel", json!({"sessionId": self.session_id}));
        }
    }
}

/// The id of the first of `options` of one of `kinds`, in `kinds` order.
pub(super) fn option_id(options: &[Value], kinds: &[&str]) -> Option<String> {
    kinds.iter().find_map(|k| {
        options
            .iter()
            .find(|o| o["kind"] == *k)
            .and_then(|o| o["optionId"].as_str())
            .map(str::to_string)
    })
}
