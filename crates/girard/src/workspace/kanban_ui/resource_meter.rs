//! The board header's meter of the CPU and memory Girard's agents use,
//! against the whole computer, and its popover listing each agent.
//!
//! One meter serves every board. It samples while the workspace shows a
//! board, and redraws only when what it shows changes, since that redraws
//! the board around it.

use crate::design::px;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gpui_kit::component::popover::PopoverState;

use super::*;
use crate::containers::ContainerStats;
use crate::processes::{Machine, Scanner, Usage, usage_by_session};

/// How often a shown meter samples.
const POLL: Duration = Duration::from_secs(2);
/// When a board is shown, the wait between the sample that starts measuring
/// CPU afresh and the first one shown: longer than sysinfo's minimum.
const BASELINE: Duration = Duration::from_millis(500);
/// Podman is slow to answer, so containers are asked every this many samples.
const CONTAINERS_EVERY: u32 = 2;
/// An idle row's opacity.
const IDLE_OPACITY: f32 = 0.62;
/// The narrowest board header with room for the meter's bars, and for its
/// numbers; narrower ones show only the count.
const FULL_WIDTH: f32 = 920.;
const NUMBERS_WIDTH: f32 = 640.;

/// How much of the meter a board's header has room for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Density {
    #[default]
    Full,
    Numbers,
    Count,
}

impl Density {
    fn for_width(width: Pixels) -> Self {
        if width >= px(FULL_WIDTH) {
            Self::Full
        } else if width >= px(NUMBERS_WIDTH) {
            Self::Numbers
        } else {
            Self::Count
        }
    }
}

/// A session the meter counts, as the workspace describes it.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::workspace) struct AgentRef {
    pub id: String,
    pub title: SharedString,
    pub project: Option<SharedString>,
    /// The agent or harness running it.
    pub agent: SharedString,
    /// Busy with a turn.
    pub working: bool,
    pub sandboxed: bool,
}

/// Every session with a process, read each sample; empty once the workspace
/// is gone.
pub(in crate::workspace) type AgentSource = Rc<dyn Fn(&App) -> Vec<AgentRef>>;

/// One sample: the computer, and each session's use.
#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::workspace) struct Sample {
    pub machine: Machine,
    pub sessions: HashMap<String, Usage>,
    /// Whether CPU was measured over an interval: the first scan's is 0.
    pub cpu_known: bool,
    /// Sessions whose CPU isn't measured yet even so: containers podman has
    /// reported only once, or can't report CPU for.
    pub cpu_unknown: HashSet<String>,
}

/// A container's use at the last podman call.
#[derive(Clone, Copy, Debug)]
struct ContainerReading {
    cpu_nanos: Option<u64>,
    at: Instant,
    usage: Usage,
    cpu_known: bool,
}

/// The process table, and the containers' CPU time, kept between samples.
struct Sampler {
    scanner: Scanner,
    containers: HashMap<String, ContainerReading>,
    /// Samples since podman was last asked.
    since_containers: u32,
    scans: u32,
}

impl Default for Sampler {
    fn default() -> Self {
        Self {
            scanner: Scanner::with_cpu(),
            containers: HashMap::new(),
            since_containers: 0,
            scans: 0,
        }
    }
}

impl Sampler {
    /// Blocking. Podman is asked when `containers` is set, and otherwise
    /// every [`CONTAINERS_EVERY`] samples, since it's slow.
    fn sample(&mut self, containers: bool) -> Sample {
        let processes = self.scanner.scan();
        self.scans += 1;
        // After the scan, which refreshed the CPU times.
        let machine = self.scanner.machine();
        if containers || self.since_containers + 1 >= CONTAINERS_EVERY {
            let now = Instant::now();
            self.containers = container_readings(
                &crate::containers::session_stats(),
                &self.containers,
                now,
                machine.cores,
            );
            self.since_containers = 0;
        } else {
            self.since_containers += 1;
        }
        let mut sessions = usage_by_session(&processes);
        let cpu_unknown = merge_containers(&mut sessions, &self.containers);
        Sample {
            machine,
            sessions,
            cpu_known: self.scans > 1,
            cpu_unknown,
        }
    }
}

/// Puts each container's use in `sessions` in place of what the host's
/// processes tagged with its session use: its processes may show on the host
/// too, and the container's figures cover them all. Returns the sessions
/// whose CPU isn't known.
fn merge_containers(
    sessions: &mut HashMap<String, Usage>,
    containers: &HashMap<String, ContainerReading>,
) -> HashSet<String> {
    let mut cpu_unknown = HashSet::new();
    for (session, container) in containers {
        sessions.insert(session.clone(), container.usage);
        if !container.cpu_known {
            cpu_unknown.insert(session.clone());
        }
    }
    cpu_unknown
}

/// Each container's use: its memory, and its share of the computer's CPU
/// since the `previous` podman call, unknown for a container new since then.
fn container_readings(
    stats: &[ContainerStats],
    previous: &HashMap<String, ContainerReading>,
    now: Instant,
    cores: usize,
) -> HashMap<String, ContainerReading> {
    stats
        .iter()
        .map(|s| {
            let cpu = previous.get(&s.session).and_then(|last| {
                let used = s.cpu_nanos?.checked_sub(last.cpu_nanos?)?;
                let wall = now.checked_duration_since(last.at)?.as_nanos() as f64;
                (wall > 0.).then(|| used as f64 / wall / cores.max(1) as f64 * 100.)
            });
            let reading = ContainerReading {
                cpu_nanos: s.cpu_nanos,
                at: now,
                usage: Usage {
                    cpu: cpu.unwrap_or(0.) as f32,
                    memory: s.memory.unwrap_or(0),
                },
                cpu_known: cpu.is_some(),
            };
            (s.session.clone(), reading)
        })
        .collect()
}

/// What the meter shows, its numbers rounded as they're written, so two
/// readings that look the same compare equal.
#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::workspace) struct Reading {
    /// Sessions busy with a turn, in every project.
    pub working: usize,
    /// Percent of the computer's CPU; `None` until measured.
    pub agents_cpu: Option<f32>,
    pub machine_cpu: Option<f32>,
    pub agents_memory: u64,
    pub memory_used: u64,
    pub memory_total: u64,
    /// Working agents, then idle ones still running, each by memory.
    pub rows: Vec<AgentRow>,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::workspace) struct AgentRow {
    pub id: String,
    pub title: SharedString,
    /// "Working · girard · Claude Code · container".
    pub detail: SharedString,
    pub working: bool,
    pub cpu: Option<f32>,
    pub memory: u64,
    /// Shares of the busiest agent's, for the rows' bars.
    pub cpu_share: f32,
    pub memory_share: f32,
}

impl Reading {
    pub(in crate::workspace) fn new(agents: &[AgentRef], sample: &Sample) -> Self {
        let known = |cpu: f32| sample.cpu_known.then(|| round_cpu(cpu));
        let mut cpu_missing = false;
        let mut rows: Vec<AgentRow> = agents
            .iter()
            .filter_map(|agent| {
                let usage = sample.sessions.get(&agent.id).copied().unwrap_or_default();
                if !agent.working && usage.memory == 0 {
                    return None;
                }
                let mut detail = vec![if agent.working { "Working" } else { "Idle" }.to_string()];
                detail.extend(agent.project.as_ref().map(ToString::to_string));
                detail.push(agent.agent.to_string());
                if agent.sandboxed {
                    detail.push("container".into());
                }
                Some(AgentRow {
                    id: agent.id.clone(),
                    title: agent.title.clone(),
                    detail: detail.join(" · ").into(),
                    working: agent.working,
                    cpu: if sample.cpu_unknown.contains(&agent.id) {
                        cpu_missing = true;
                        None
                    } else {
                        known(usage.cpu)
                    },
                    memory: round_bytes(usage.memory),
                    cpu_share: 0.,
                    memory_share: 0.,
                })
            })
            .collect();
        rows.sort_by_key(|row| (!row.working, std::cmp::Reverse(row.memory)));
        let most_cpu = rows.iter().filter_map(|r| r.cpu).fold(0., f32::max);
        let most_memory = rows.iter().map(|r| r.memory).max().unwrap_or(0);
        for row in &mut rows {
            row.cpu_share = share(row.cpu.unwrap_or(0.), most_cpu);
            row.memory_share = share(row.memory as f32, most_memory as f32);
        }
        let total = rows.iter().fold(Usage::default(), |mut total, row| {
            total += Usage {
                cpu: row.cpu.unwrap_or(0.),
                memory: row.memory,
            };
            total
        });
        Self {
            working: agents.iter().filter(|a| a.working).count(),
            // A total without an agent's CPU would read low.
            agents_cpu: known(total.cpu).filter(|_| !cpu_missing),
            machine_cpu: known(sample.machine.cpu),
            agents_memory: round_bytes(total.memory),
            memory_used: round_bytes(sample.machine.memory_used),
            memory_total: round_bytes(sample.machine.memory_total),
            rows,
        }
    }

    /// The agents' and everything else's shares of the computer's CPU.
    fn cpu_shares(&self) -> (f32, f32) {
        let agents = self.agents_cpu.unwrap_or(0.);
        let machine = self.machine_cpu.unwrap_or(0.).max(agents);
        (share(agents, 100.), share(machine - agents, 100.))
    }

    /// The agents' and everything else's shares of the computer's memory.
    fn memory_shares(&self) -> (f32, f32) {
        let total = self.memory_total as f32;
        let used = self.memory_used.max(self.agents_memory);
        (
            share(self.agents_memory as f32, total),
            share((used - self.agents_memory) as f32, total),
        )
    }
}

/// `value` as a share of `whole`, in 2% steps.
fn share(value: f32, whole: f32) -> f32 {
    if whole <= 0. {
        return 0.;
    }
    ((value / whole).clamp(0., 1.) * 50.).round() / 50.
}

/// CPU as [`cpu_text`] writes it: a tenth of a percent below 10%.
fn round_cpu(cpu: f32) -> f32 {
    if cpu < 10. {
        (cpu * 10.).round() / 10.
    } else {
        cpu.round()
    }
}

/// Bytes as `human_bytes` writes them: whole megabytes, tenths of a gigabyte.
fn round_bytes(bytes: u64) -> u64 {
    const GB: u64 = 1 << 30;
    let step = if bytes >= GB {
        GB as f64 / 10.
    } else {
        (1 << 20) as f64
    };
    ((bytes as f64 / step).round() * step) as u64
}

fn cpu_text(cpu: Option<f32>) -> String {
    match cpu {
        None => "–".into(),
        Some(cpu) if cpu < 10. => format!("{cpu:.1}%"),
        Some(cpu) => format!("{cpu:.0}%"),
    }
}

/// The header's meter: how many agents work, and what they use.
pub(in crate::workspace) struct ResourceMeter {
    agents: AgentSource,
    workspace: WeakEntity<Workspace>,
    sampler: Arc<Mutex<Sampler>>,
    reading: Reading,
    density: Density,
    /// The project whose board shows the meter; it samples only meanwhile.
    shown: Option<String>,
    panel: Option<Entity<ResourcePanel>>,
    /// Samples while a board is shown.
    _poll: Option<Task<()>>,
}

impl ResourceMeter {
    pub(in crate::workspace) fn new(agents: AgentSource, workspace: WeakEntity<Workspace>) -> Self {
        Self {
            agents,
            workspace,
            sampler: Arc::default(),
            reading: Reading::default(),
            density: Density::default(),
            shown: None,
            panel: None,
            _poll: None,
        }
    }

    /// A meter that always shows `reading`, sampling nothing: for tests.
    #[cfg(test)]
    pub(in crate::workspace) fn fixed(reading: Reading) -> Self {
        Self {
            reading,
            ..Self::new(Rc::new(|_| Vec::new()), WeakEntity::new_invalid())
        }
    }

    /// Which project's board the workspace shows, if any. Sampling starts
    /// afresh when a board appears, so its first CPU figures cover the last
    /// moment rather than the time it was hidden, and stops when none shows.
    pub(in crate::workspace) fn show(&mut self, project: Option<&str>, cx: &mut Context<Self>) {
        let was_shown = self.shown.is_some();
        self.shown = project.map(str::to_string);
        match (was_shown, project.is_some()) {
            (false, true) => self._poll = Some(self.poll(cx)),
            (true, false) => self._poll = None,
            _ => {}
        }
    }

    fn poll(&mut self, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            // A baseline for CPU, shown only when there is nothing better.
            let Ok(baseline) = this.update(cx, |this, cx| this.sample(true, cx)) else {
                return;
            };
            let baseline = baseline.await;
            if this
                .update(cx, |this, cx| {
                    if this.reading == Reading::default() {
                        this.set_reading(baseline, cx);
                    }
                })
                .is_err()
            {
                return;
            }
            let mut wait = BASELINE;
            loop {
                // The first after the baseline asks podman again, so
                // containers' CPU is measured from the start too.
                let first = wait == BASELINE;
                cx.background_executor().timer(wait).await;
                wait = POLL;
                let Ok(sample) = this.update(cx, |this, cx| this.sample(first, cx)) else {
                    return;
                };
                let reading = sample.await;
                if this
                    .update(cx, |this, cx| this.set_reading(reading, cx))
                    .is_err()
                {
                    return;
                }
            }
        })
    }

    fn set_reading(&mut self, reading: Reading, cx: &mut Context<Self>) {
        if self.reading != reading {
            self.reading = reading;
            cx.notify();
        }
    }

    /// Fits the meter to a board header `width` wide.
    pub(in crate::workspace) fn fit(&mut self, width: Pixels, cx: &mut Context<Self>) {
        let density = Density::for_width(width);
        if self.density != density {
            self.density = density;
            cx.notify();
        }
    }

    /// Samples on the background executor, asking podman too when
    /// `containers` is set.
    fn sample(&mut self, containers: bool, cx: &mut Context<Self>) -> Task<Reading> {
        let agents = (self.agents)(cx);
        let sampler = self.sampler.clone();
        cx.background_executor().spawn(async move {
            let sample = sampler
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .sample(containers);
            Reading::new(&agents, &sample)
        })
    }

    fn panel(&mut self, cx: &mut Context<Self>) -> Entity<ResourcePanel> {
        if let Some(panel) = &self.panel {
            return panel.clone();
        }
        let meter = cx.entity();
        let workspace = self.workspace.clone();
        let panel = cx.new(|cx| ResourcePanel::new(meter, workspace, cx));
        self.panel = Some(panel.clone());
        panel
    }
}

impl Render for ResourceMeter {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let brand = design::brand(cx);
        let reading = &self.reading;
        let working = reading.working;
        let badge = div()
            .min_w(px(18.))
            .h(px(18.))
            .px_1()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .font_semibold()
            .map(|d| {
                if working > 0 {
                    d.bg(brand.accent_soft).text_color(brand.accent_text)
                } else {
                    d.bg(theme.secondary).text_color(theme.muted_foreground)
                }
            })
            .child(working.to_string());
        let meter = |label: &'static str, shares: (f32, f32), value: String| {
            h_flex()
                .gap_1p5()
                .child(div().text_color(theme.muted_foreground).child(label))
                .child(stacked_bar(px(6.), shares, &theme, brand).w(px(44.)))
                .child(
                    div()
                        .font_family(theme.mono_font_family.clone())
                        .child(value),
                )
        };
        let memory = crate::text::human_bytes(reading.agents_memory);
        let label = format!(
            "{} working, CPU {}, memory {memory}",
            crate::text::count(working, "agent", "agents"),
            cpu_text(reading.agents_cpu),
        );
        let trigger = design::compact_button("board-resources")
            .small()
            .ghost()
            .px_2()
            .accessibility_label(label)
            .tooltip("Agent resource usage")
            .child(match self.density {
                Density::Full => h_flex()
                    .gap_3()
                    .text_xs()
                    .font_medium()
                    .child(
                        h_flex().gap_1p5().child(badge).child(
                            div()
                                .text_color(theme.muted_foreground)
                                .child(if working == 1 { "agent" } else { "agents" }),
                        ),
                    )
                    .child(meter(
                        "CPU",
                        reading.cpu_shares(),
                        cpu_text(reading.agents_cpu),
                    ))
                    .child(meter("RAM", reading.memory_shares(), memory)),
                Density::Numbers => h_flex()
                    .gap_1p5()
                    .text_xs()
                    .font_medium()
                    .child(badge)
                    .child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .child(cpu_text(reading.agents_cpu)),
                    )
                    .child(div().text_color(theme.muted_foreground).child("·"))
                    .child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .child(memory),
                    ),
                Density::Count => h_flex().text_xs().font_medium().child(badge),
            });
        let panel = self.panel(cx);
        Popover::new("board-resources-popover")
            .anchor(Anchor::TopRight)
            .w(design::layout_px(420.))
            .trigger(trigger)
            .content(move |_, _, cx| {
                let popover = cx.entity().downgrade();
                panel.update(cx, |panel, _| panel.popover = Some(popover));
                panel.clone()
            })
    }
}

/// A bar of the agents' share in the accent and everything else's in gray, on a
/// track that is what's free. GPUI clips children to a rectangle, not to the
/// track's rounded corners, so the segments carry the corners at the ends.
fn stacked_bar(
    height: Pixels,
    (agents, other): (f32, f32),
    theme: &Theme,
    brand: design::Brand,
) -> Div {
    let radius = height / 2.;
    let full = agents + other >= 0.999;
    h_flex()
        .flex_shrink_0()
        .h(height)
        .rounded_full()
        .bg(theme.border)
        .child(
            div()
                .h_full()
                .w(relative(agents))
                .rounded_l(radius)
                .when(full && other <= 0., |d| d.rounded_r(radius))
                .bg(brand.accent),
        )
        .child(
            div()
                .h_full()
                .w(relative(other))
                .when(agents <= 0., |d| d.rounded_l(radius))
                .when(full, |d| d.rounded_r(radius))
                .bg(other_color(theme)),
        )
}

/// Everything on the computer that isn't an agent.
fn other_color(theme: &Theme) -> Hsla {
    theme.muted_foreground.opacity(0.45)
}

/// The popover: the computer's CPU and memory, then each agent's.
pub(in crate::workspace) struct ResourcePanel {
    meter: Entity<ResourceMeter>,
    workspace: WeakEntity<Workspace>,
    /// The popover showing it, closed when a row opens its conversation.
    popover: Option<WeakEntity<PopoverState>>,
    _meter: Subscription,
}

impl ResourcePanel {
    fn new(
        meter: Entity<ResourceMeter>,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            _meter: cx.observe(&meter, |_, _, cx| cx.notify()),
            meter,
            workspace,
            popover: None,
        }
    }

    fn open(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(popover) = self.popover.as_ref().and_then(WeakEntity::upgrade) {
            popover.update(cx, |p, cx| p.dismiss(window, cx));
        }
        self.workspace
            .update(cx, |w, cx| {
                if let Some(session) = w.session_by_id(id, cx) {
                    w.activate(session, window, cx);
                }
            })
            .ok();
    }

    /// Opens the Processes tab of the project whose board shows the meter.
    fn open_processes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.meter.read(cx).shown.clone();
        if let Some(popover) = self.popover.as_ref().and_then(WeakEntity::upgrade) {
            popover.update(cx, |p, cx| p.dismiss(window, cx));
        }
        self.workspace
            .update(cx, |w, cx| {
                if let Some(project) = &project {
                    w.show_processes(project, None, cx);
                }
            })
            .ok();
    }
}

impl Render for ResourcePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let brand = design::brand(cx);
        let reading = self.meter.read(cx).reading.clone();
        let mono = theme.mono_font_family.clone();
        let machine_row = |label: &'static str, shares, value: String, of: String| {
            h_flex()
                .gap_2p5()
                .child(
                    div()
                        .w(px(52.))
                        .flex_shrink_0()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(stacked_bar(px(8.), shares, &theme, brand).flex_1())
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .w(px(144.))
                        .justify_end()
                        .gap_1()
                        .font_family(mono.clone())
                        .child(value)
                        .child(div().text_color(theme.muted_foreground).child(of)),
                )
        };
        let swatch = |color: Hsla, label: &'static str| {
            h_flex()
                .gap_1()
                .child(div().size(px(8.)).rounded(px(2.)).bg(color))
                .child(label)
        };
        let machine = v_flex()
            .gap_2()
            .child(machine_row(
                "CPU",
                reading.cpu_shares(),
                cpu_text(reading.agents_cpu),
                format!("of {}", cpu_text(reading.machine_cpu)),
            ))
            .child(machine_row(
                "Memory",
                reading.memory_shares(),
                crate::text::human_bytes(reading.agents_memory),
                format!("of {}", crate::text::human_bytes(reading.memory_used)),
            ))
            .child(
                h_flex()
                    .pl(px(62.))
                    .gap_3p5()
                    .text_color(theme.muted_foreground)
                    .child(swatch(brand.accent, "Agents"))
                    .child(swatch(other_color(&theme), "Everything else"))
                    .child(swatch(theme.border, "Free"))
                    .child(div().flex_1())
                    .child(format!(
                        "{} in all",
                        crate::text::human_bytes(reading.memory_total)
                    )),
            );
        let bar = |value: String, share: f32| {
            v_flex()
                .gap(px(3.))
                .child(div().font_family(mono.clone()).child(value))
                .child(
                    div()
                        .h(px(4.))
                        .w_full()
                        .rounded_full()
                        .bg(theme.border)
                        .child(
                            div()
                                .h_full()
                                .w(relative(share))
                                .rounded_full()
                                .bg(brand.accent),
                        ),
                )
        };
        let rows = reading.rows.iter().enumerate().map(|(ix, row)| {
            let id = row.id.clone();
            h_flex()
                .id(("resource-agent", ix))
                .h(px(40.))
                .px_1p5()
                .gap_2p5()
                .rounded(theme.radius)
                .cursor_pointer()
                .hover(|s| s.bg(theme.muted))
                .when(!row.working, |d| d.opacity(IDLE_OPACITY))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .font_medium()
                                .truncate()
                                .child(row.title.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_color(theme.muted_foreground)
                                .child(row.detail.clone()),
                        ),
                )
                .child(
                    div()
                        .w(px(84.))
                        .flex_shrink_0()
                        .child(bar(cpu_text(row.cpu), row.cpu_share)),
                )
                .child(
                    div()
                        .w(px(104.))
                        .flex_shrink_0()
                        .child(bar(crate::text::human_bytes(row.memory), row.memory_share)),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.open(&id, window, cx)))
        });
        let list = v_flex()
            .gap_0p5()
            .child(
                h_flex()
                    .h(px(24.))
                    .px_1p5()
                    .gap_2p5()
                    .text_color(theme.muted_foreground)
                    .child(div().flex_1().child(format!("{} working", reading.working)))
                    .child(div().w(px(84.)).child("CPU"))
                    .child(div().w(px(104.)).child("Memory")),
            )
            .children(rows)
            .when(reading.rows.is_empty(), |d| {
                d.child(
                    div()
                        .px_1p5()
                        .py_2()
                        .text_color(theme.muted_foreground)
                        .child("No agents running"),
                )
            });
        v_flex()
            .gap_3()
            .text_xs()
            .child(machine)
            .child(div().h(px(1.)).bg(theme.border))
            .child(list)
            .child(
                h_flex()
                    .justify_between()
                    .text_color(theme.muted_foreground)
                    .child("Bars are relative to the busiest agent")
                    .child(
                        design::compact_button("resource-processes")
                            .small()
                            .ghost()
                            .label("Open Processes")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_processes(window, cx)),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;
    const MB: u64 = 1 << 20;

    fn agent(id: &str, working: bool) -> AgentRef {
        AgentRef {
            id: id.into(),
            title: format!("Ticket {id}").into(),
            project: Some("girard".into()),
            agent: "Claude Code".into(),
            working,
            sandboxed: false,
        }
    }

    fn sample(sessions: &[(&str, f32, u64)]) -> Sample {
        Sample {
            machine: Machine {
                cpu: 38.2,
                memory_used: 18 * GB,
                memory_total: 32 * GB,
                cores: 16,
            },
            sessions: sessions
                .iter()
                .map(|&(id, cpu, memory)| (id.to_string(), Usage { cpu, memory }))
                .collect(),
            cpu_known: true,
            cpu_unknown: HashSet::new(),
        }
    }

    #[::core::prelude::v1::test]
    fn lists_working_agents_first_then_idle_ones_still_running() {
        let agents = [
            agent("a", true),
            agent("b", false),
            agent("c", true),
            // Idle and without processes: not listed.
            agent("d", false),
        ];
        let reading = Reading::new(
            &agents,
            &sample(&[
                ("a", 2., 200 * MB),
                ("b", 0., 900 * MB),
                ("c", 8., 400 * MB),
                ("x", 50., 4 * GB),
            ]),
        );
        assert_eq!(reading.working, 2);
        let ids: Vec<&str> = reading.rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["c", "a", "b"]);
        // Only the listed agents count; "x" is no session of this Girard.
        assert_eq!(reading.agents_cpu, Some(10.));
        assert_eq!(crate::text::human_bytes(reading.agents_memory), "1.5 GB");
        assert_eq!(reading.machine_cpu, Some(38.));
        assert_eq!(reading.rows[0].detail, "Working · girard · Claude Code");
        assert_eq!(reading.rows[2].detail, "Idle · girard · Claude Code");
    }

    #[::core::prelude::v1::test]
    fn scales_row_bars_to_the_busiest_agent() {
        let reading = Reading::new(
            &[agent("a", true), agent("b", true)],
            &sample(&[("a", 8., 400 * MB), ("b", 2., 100 * MB)]),
        );
        assert_eq!(reading.rows[0].cpu_share, 1.);
        assert_eq!(reading.rows[0].memory_share, 1.);
        assert_eq!(reading.rows[1].cpu_share, 0.26);
        assert_eq!(reading.rows[1].memory_share, 0.26);
        assert_eq!(reading.cpu_shares(), (0.1, 0.28));
    }

    #[::core::prelude::v1::test]
    fn readings_that_look_the_same_are_equal() {
        let agents = [agent("a", true)];
        let one = Reading::new(&agents, &sample(&[("a", 2.01, 400 * MB)]));
        let two = Reading::new(&agents, &sample(&[("a", 2.04, 400 * MB + 1000)]));
        assert_eq!(one, two);
        let three = Reading::new(&agents, &sample(&[("a", 2.2, 400 * MB)]));
        assert_ne!(one, three);
    }

    #[::core::prelude::v1::test]
    fn cpu_is_unknown_before_a_second_scan() {
        let mut first = sample(&[("a", 0., 400 * MB)]);
        first.cpu_known = false;
        let reading = Reading::new(&[agent("a", true)], &first);
        assert_eq!(reading.agents_cpu, None);
        assert_eq!(cpu_text(reading.agents_cpu), "–");
        assert_eq!(cpu_text(Some(9.4)), "9.4%");
        assert_eq!(cpu_text(Some(38.)), "38%");
    }

    #[::core::prelude::v1::test]
    fn container_cpu_is_its_time_over_the_wall_time() {
        let start = Instant::now();
        let stats = |session: &str, cpu_nanos| ContainerStats {
            session: session.into(),
            memory_text: "600MB / 8GB".into(),
            memory: Some(600 * MB),
            cpu_nanos,
        };
        let first = container_readings(
            &[stats("a", Some(1_000_000_000)), stats("old", None)],
            &HashMap::new(),
            start,
            4,
        );
        // Nothing to measure from yet.
        assert!(!first["a"].cpu_known);
        assert_eq!(first["a"].usage.memory, 600 * MB);
        let second = container_readings(
            &[
                stats("a", Some(3_000_000_000)),
                stats("old", None),
                stats("new", Some(9_000_000_000)),
            ],
            &first,
            start + Duration::from_secs(2),
            4,
        );
        // 2s of CPU in 2s on 4 cores: a quarter of the computer.
        assert!(second["a"].cpu_known);
        assert_eq!(second["a"].usage.cpu, 25.);
        // A podman without `.CPUNano`, and a container new since the last call.
        assert!(!second["old"].cpu_known);
        assert!(!second["new"].cpu_known);
    }

    #[::core::prelude::v1::test]
    fn containers_replace_their_sessions_host_processes() {
        let reading = |cpu_known| ContainerReading {
            cpu_nanos: Some(1),
            at: Instant::now(),
            usage: Usage {
                cpu: 25.,
                memory: 600 * MB,
            },
            cpu_known,
        };
        let mut sessions = HashMap::from([
            // The container's processes, seen on the host with its tag.
            (
                "a".to_string(),
                Usage {
                    cpu: 20.,
                    memory: 500 * MB,
                },
            ),
            (
                "host".to_string(),
                Usage {
                    cpu: 1.,
                    memory: 100 * MB,
                },
            ),
        ]);
        let unknown = merge_containers(
            &mut sessions,
            &HashMap::from([("a".into(), reading(true)), ("b".into(), reading(false))]),
        );
        assert_eq!(
            sessions["a"],
            Usage {
                cpu: 25.,
                memory: 600 * MB
            }
        );
        assert_eq!(sessions["host"].memory, 100 * MB);
        assert_eq!(sessions["b"].memory, 600 * MB);
        assert_eq!(unknown, HashSet::from(["b".to_string()]));
    }

    #[::core::prelude::v1::test]
    fn an_agent_without_cpu_leaves_the_total_unknown() {
        let mut sample = sample(&[("a", 4., 400 * MB), ("b", 0., 600 * MB)]);
        sample.cpu_unknown.insert("b".into());
        let reading = Reading::new(&[agent("a", true), agent("b", true)], &sample);
        let b = reading.rows.iter().find(|r| r.id == "b").unwrap();
        assert_eq!(b.cpu, None);
        assert_eq!(cpu_text(b.cpu), "–");
        assert_eq!(reading.agents_cpu, None);
        assert_eq!(reading.machine_cpu, Some(38.));
    }

    #[::core::prelude::v1::test]
    fn rounds_bytes_as_they_are_written() {
        assert_eq!(round_bytes(400 * MB + 1000), 400 * MB);
        assert_eq!(round_bytes(3 * GB + 30 * MB), 3 * GB);
        assert_eq!(
            crate::text::human_bytes(round_bytes(3 * GB + 60 * MB)),
            "3.1 GB"
        );
    }

    mod polling {
        use super::super::{BASELINE, POLL, ResourceMeter};
        use gpui_kit::{AppContext as _, WeakEntity};
        use std::rc::Rc;

        #[gpui_kit::test]
        fn samples_only_while_a_board_shows(cx: &mut gpui_kit::TestAppContext) {
            let samples = Rc::new(std::cell::Cell::new(0));
            let counted = samples.clone();
            let meter = cx.new(|_| {
                ResourceMeter::new(
                    Rc::new(move |_| {
                        counted.set(counted.get() + 1);
                        Vec::new()
                    }),
                    WeakEntity::new_invalid(),
                )
            });
            let wait = |cx: &mut gpui_kit::TestAppContext, time| {
                cx.executor().advance_clock(time);
                cx.run_until_parked();
            };
            wait(cx, POLL * 3);
            assert_eq!(samples.get(), 0);

            meter.update(cx, |m, cx| m.show(Some("p"), cx));
            cx.run_until_parked();
            // The baseline, then the first sample shown soon after.
            assert_eq!(samples.get(), 1);
            wait(cx, BASELINE);
            assert_eq!(samples.get(), 2);
            // Readings that don't change, and nothing drawn, don't stop it.
            wait(cx, POLL * 3);
            assert_eq!(samples.get(), 5);
            // Another board: still sampling, with no new baseline.
            meter.update(cx, |m, cx| m.show(Some("q"), cx));
            wait(cx, POLL);
            assert_eq!(samples.get(), 6);
            assert_eq!(
                meter.read_with(cx, |m, _| m.shown.clone()),
                Some("q".into())
            );

            meter.update(cx, |m, cx| m.show(None, cx));
            wait(cx, POLL * 3);
            assert_eq!(samples.get(), 6);
            // Shown again: measured afresh at once.
            meter.update(cx, |m, cx| m.show(Some("p"), cx));
            cx.run_until_parked();
            assert_eq!(samples.get(), 7);
        }
    }
}
