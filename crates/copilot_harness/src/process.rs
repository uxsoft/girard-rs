use super::*;

pub struct CopilotProcess {
    pub(super) rpc: Arc<RpcClient>,
    pub(super) commands: mpsc::UnboundedSender<Command>,
}

impl AgentProcess for CopilotProcess {
    fn send_user_message(&self, text: &str, attachments: &[Attachment]) {
        let _ = self
            .commands
            .send(Command::Send(text.to_string(), attachments.to_vec()));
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

    fn kill(&self) {
        self.rpc.kill();
    }
}

impl Drop for CopilotProcess {
    fn drop(&mut self) {
        self.rpc.kill();
    }
}
