use super::*;

pub struct CodexProcess {
    pub(super) rpc: Arc<RpcClient>,
    pub(super) commands: mpsc::UnboundedSender<Command>,
}

impl AgentProcess for CodexProcess {
    fn send_user_message(&self, text: &str, attachments: &[Attachment]) {
        let _ = self
            .commands
            .send(Command::Send(text.to_string(), attachments.to_vec()));
    }

    fn steer(&self, text: &str, attachments: &[Attachment]) -> bool {
        let _ = self
            .commands
            .send(Command::Steer(text.to_string(), attachments.to_vec()));
        true
    }

    fn respond_permission(&self, request_id: &str, decision: PermissionDecision) {
        let _ = self
            .commands
            .send(Command::Permission(request_id.to_string(), decision));
    }

    fn interrupt(&self) {
        let _ = self.commands.send(Command::Interrupt);
    }

    fn set_mode(&self, mode: &str) {
        let _ = self.commands.send(Command::Mode(mode.to_string()));
    }

    fn set_model(&self, model: &str) -> bool {
        let _ = self.commands.send(Command::Model(model.to_string()));
        true
    }

    fn set_effort(&self, effort: Option<&str>, default: Option<&str>) -> bool {
        let _ = self.commands.send(Command::Effort(
            effort.map(str::to_string),
            default.map(str::to_string),
        ));
        true
    }

    fn kill(&self) {
        self.rpc.kill();
    }
}

impl Drop for CodexProcess {
    fn drop(&mut self) {
        self.rpc.kill();
    }
}
