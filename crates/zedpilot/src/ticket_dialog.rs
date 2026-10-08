use crate::{harnesses, kanban::Ticket, provider_hub::ProviderHub};
use agent_core::HarnessKind;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
    v_flex,
};
use gpui_kit::*;

pub struct TicketDialog {
    ticket: Ticket,
    title: Entity<InputState>,
    prompt: Entity<TextareaState>,
    hub: Entity<ProviderHub>,
    editing: bool,
}
pub struct Saved(pub Ticket);
impl EventEmitter<Saved> for TicketDialog {}
impl TicketDialog {
    pub fn new(
        ticket: Ticket,
        editing: bool,
        hub: Entity<ProviderHub>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(ticket.title.clone())
                .placeholder("Ticket title")
        });
        let prompt = cx.new(|cx| {
            TextareaState::new(window, cx)
                .default_value(ticket.prompt.clone())
                .auto_grow(5, 12)
                .placeholder("What should the agent work on?")
        });
        Self {
            ticket,
            title,
            prompt,
            hub,
            editing,
        }
    }
    fn select_harness(&mut self, kind: HarnessKind, cx: &mut Context<Self>) {
        self.ticket.harness = kind;
        self.ticket.execution_mode = harnesses::get(kind).default_mode();
        if let Some(c) = self.hub.read(cx).default_choice(kind, None, None) {
            self.ticket.provider = c.provider_id;
            self.ticket.model = Some(c.model.id);
        } else {
            self.ticket.model = None;
        }
        cx.notify();
    }
    /// Validates the form and emits [`Saved`]; the opener closes the dialog.
    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title.read(cx).value().trim().to_string();
        let prompt = self.prompt.read(cx).value().trim().to_string();
        if title.is_empty() || prompt.is_empty() {
            window.push_notification("Enter a title and prompt.", cx);
            return;
        }
        self.ticket.title = title;
        self.ticket.prompt = prompt;
        cx.emit(Saved(self.ticket.clone()));
    }
}
impl Render for TicketDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let harness = self.ticket.harness;
        let models = self.hub.read(cx).models_for(harness);
        let modes = harnesses::get(harness)
            .modes()
            .into_iter()
            .filter(|m| Some(m.id.clone()) != harnesses::get(harness).plan_mode())
            .collect::<Vec<_>>();
        let mode_label = modes
            .iter()
            .find(|m| m.id == self.ticket.execution_mode)
            .map(|m| m.label.clone())
            .unwrap_or_else(|| self.ticket.execution_mode.clone());
        let model_label = models
            .iter()
            .find(|m| {
                m.provider_id == self.ticket.provider
                    && Some(&m.model.id) == self.ticket.model.as_ref()
            })
            .map(|m| m.model.display_name().to_string())
            .or(self.ticket.model.clone())
            .unwrap_or("Choose model".into());
        let weak_h = weak.clone();
        let weak_m = weak.clone();
        let harnesses = HarnessKind::ALL
            .into_iter()
            .map(|h| {
                (
                    h,
                    harnesses::binary(h).is_some() && self.hub.read(cx).harness_usable(h),
                )
            })
            .collect::<Vec<_>>();
        v_flex().gap_3()
            .child("Title").child(Input::new(&self.title))
            .child("Prompt").child(Textarea::new(&self.prompt))
            .child(h_flex().gap_2().flex_wrap()
                .child(Button::new("ticket-harness").secondary().small().label(harness.label()).dropdown_caret(true).dropdown_menu(move |mut menu,_,_| {
                    for (kind,enabled) in &harnesses { let weak = weak_h.clone(); let kind = *kind; menu = menu.item(PopupMenuItem::new(kind.label()).disabled(!enabled).checked(kind == harness).on_click(move |_,_,cx| { weak.update(cx,|this,cx|this.select_harness(kind,cx)).ok(); })); } menu
                }))
                .child(Button::new("ticket-model").secondary().small().label(model_label).dropdown_caret(true).dropdown_menu(move |mut menu,_,_| {
                    for model in &models { let weak = weak_m.clone(); let provider = model.provider_id.clone(); let id = model.model.id.clone(); menu = menu.item(PopupMenuItem::new(format!("{} · {}",model.provider_name,model.model.display_name())).on_click(move |_,_,cx| { weak.update(cx,|this,cx| { this.ticket.provider=provider.clone(); this.ticket.model=Some(id.clone()); cx.notify(); }).ok(); })); } menu
                }))
                .child(Button::new("ticket-mode").secondary().small().label(format!("Execution: {mode_label}")).dropdown_caret(true).dropdown_menu(move |mut menu,_,_| {
                    for mode in &modes { let weak=weak.clone(); let id=mode.id.clone(); menu=menu.item(PopupMenuItem::new(mode.label.clone()).on_click(move |_,_,cx|{ weak.update(cx,|this,cx|{this.ticket.execution_mode=id.clone();cx.notify();}).ok(); })); } menu
                })))
            .child(div().text_xs().text_color(cx.theme().muted_foreground).child("Planning always starts in plan mode. Execution settings apply when you move to In Progress."))
            .child(h_flex().gap_2().justify_end()
                .child(Button::new("cancel-ticket").ghost().label("Cancel").on_click(|_,window,cx|window.close_dialog(cx)))
                .child(Button::new("save-ticket").primary().label(if self.editing { "Save" } else { "Add" }).on_click(cx.listener(|this,_,window,cx| this.submit(window,cx)))))
    }
}
