# Girard

A desktop agent orchestrator in the spirit of the GitHub Copilot app, built in Rust with [GPUI](https://www.gpui.rs/) (via `gpui-kit`).
Sign in with your **Claude**, **ChatGPT** or **GitHub Copilot** subscription — or add any **OpenAI-compatible endpoint** (OpenRouter, a local server, …) — and run multiple coding agents side by side, each in its own folder. Every session picks its own **harness** (Claude Code, Codex or Copilot CLI) and **model**.

## Install

Releases are on the [Releases page](https://github.com/uxsoft/girard/releases).

| Platform | How |
|---|---|
| macOS (Apple Silicon) | `brew install --cask uxsoft/tap/girard`, or open the `.dmg` and drag Girard to Applications. |
| Ubuntu 22.04+ / Debian | Download `girard_<version>_amd64.deb`, then run `sudo apt install ./girard_<version>_amd64.deb`. |
| Arch | `yay -S girard-bin` (prebuilt) or `yay -S girard-git` (built from source). |
| Any x86_64 Linux | `Girard-<version>-x86_64.AppImage`. Run it directly. For the app menu and dock icon, integrate it with a tool such as Gear Lever. |

Install the harness CLIs separately: Claude Code, `npm i -g @openai/codex`, `npm i -g @github/copilot`. When Girard starts from the Dock or an app launcher, it loads your login shell's environment, so it finds the CLIs and `node` on the PATH your shell sets up.

## Quick start

```sh
mise install          # Rust toolchain + Claude Code CLI
mise run run          # build & launch (debug)
mise run bundle       # macOS: target/release/Girard.app
```

1. Open **Settings** (gear at the bottom of the sidebar's rail, **⌘,** or *Girard → Settings…*) and, on the **Providers** tab, sign in to one or more subscriptions, connect to AWS Bedrock, or add an endpoint.
2. Click **+** next to Projects and pick or clone a repository. Each project has **Kanban** and **Orchestrator**.
3. Open **Kanban**, click **New** in the **Backlog** column, and enter a title and prompt, then pick an agent (or a custom model and harness) and the execution mode. Click a Backlog or To Do ticket to edit it, or change its agent with the picker at the top of its card. Move it to **To Do** to queue it.
4. Move the ticket to **Planning** to create its branch, worktree, and planning session. If the project has a [worktree setup](#worktree-setup), it runs first and the agent starts when it finishes. Answer the agent’s questions and review its final plan.
5. Move it to **In Progress** to approve the plan and start implementation. Discuss follow-ups in the same session.
6. Optionally, move it to **Code Review** to have a second agent review the changes, then pick which findings the ticket's agent should fix (see [Code review](#code-review)).
7. Move it to **Merge** to commit the work, merge into the configured target, push, and fast-forward the Orchestrator. Successful tickets move to **Done** after their worktree is removed. With **Merge through pull requests** on, the ticket instead gets a GitHub pull request when it moves to In Progress, and Merging squash-merges it once its required checks pass (see [Pull requests](#pull-requests)).

Or switch the board to **Autopilot** and let Girard make these moves (see [Autopilot](#autopilot)).

## Project Kanban

The board is the only way to create project work sessions. **Orchestrator** is the project’s single persistent chat in its original checkout; every ticket session uses an isolated Git worktree and also appears in its project's sidebar panel, with its code review indented beneath it. Done transcripts are retained read-only and end with a summary card: the ticket's estimated cost at public API prices, the agent's time split between the model and tool calls, time spent waiting for you, and the time from planning to Done. Backlog and To Do cards open the Add/Edit dialog; started cards open their sessions. Drag cards or use **Move to…** buttons. A started card shows its worktree's git line: commits ahead of and behind the merge target (`↑3 ↓5`), lines changed since the branch started (`+120 −40`), uncommitted files, and **Conflicts with main** when merging the target in would conflict; its tooltip has the details. It compares with the target as last fetched, refreshes every 10 seconds while the board is shown, and never fetches. Stages are forward-only, except that a To Do ticket can go back to the Backlog; a Backlog ticket can also start planning without queueing, and Code Review is optional, so an In Progress ticket can also move straight to Merging. New tickets, including those agents add and issues imported from GitHub, start in the Backlog. Right-click a card or any sidebar session (Orchestrator and automation rows included) and choose **Flag** to mark it for later: an orange flag then shows on the row and the card until you **Unflag** it.

Planning requires an installed harness and connected model. Girard forces plan mode and requires a captured final plan with no unanswered questions before implementation. Further planning feedback invalidates the previous plan. Execution uses the permission mode selected in the ticket dialog.

The **branch button** in the board's header shows the merge target and opens the repository settings, where you select the remote and target branch and apply them with **Save**. The default is `origin` and its recorded default branch; configure the target explicitly if it cannot be detected. The Orchestrator must be idle, clean, and on the target branch when merging. Girard creates a merge commit in the ticket worktree, pushes without force, then pulls with `--ff-only` in the Orchestrator. Conflicts open the ticket agent for resolution. Failed operations retain their progress and show **Retry merge**. After the merge is pushed and the Orchestrator is updated, cleanup deletes the ticket worktree and all remaining files, including ignored artifacts, untracked files, and uncommitted edits, and deletes the ticket branch and its integration commit reference. The worktree is moved aside at once and its files are deleted in the background, so a large `target/` or `node_modules/` doesn't hold up the card.

Projects without a remote work the same way, locally. When the configured remote doesn't exist, or **Remote** is set to **None (this computer only)**, tickets start from and merge into a local branch: the one checked out in the Orchestrator, unless **Merges into** names another. Girard makes the merge commit in the ticket worktree and fast-forwards the Orchestrator to it; nothing is fetched or pushed. Pull requests and issue sync need a GitHub remote, so their switches are off. Adding a remote later switches the board to it, unless Remote is set to None.

The **sync button** next to it turns **Sync tickets with GitHub issues** on or off (applied with **Save**); a green dot marks a healthy sync and a red one a failed sync, and its popover shows the status and a **Sync now** button. Sync shares the board between your computers through the remote's GitHub issues, using your `gh` sign-in. Each ticket becomes an issue labelled `girard`, and its stage is a label: `girard:todo` (not started), `girard:planning`, `girard:in-progress`, `girard:code-review` or `girard:merge`. Done closes the issue as completed; deleting a ticket closes it as not planned. Adding the `girard` label to any issue brings it onto the board, and closing a Backlog or To Do ticket's issue takes it off. Tickets that haven't started can be edited on either side and started on any computer. Whether one waits in the Backlog or is queued in To Do is each computer's own: issues arrive in the Backlog, and queueing one doesn't queue it elsewhere. The computer that starts a ticket runs it: its session, worktree and branch stay there, and other computers show the card read-only, marked *Started on another computer*, until its issue closes. Girard syncs every minute while the board is open, every five minutes otherwise, and right after changes on the board. While GitHub can't be reached, the board keeps working, the sync button's dot turns red and its popover shows the error.

### Autopilot

The **Manual | Autopilot** switch in the board's header hands the board's moves to Girard, for that project only. Autopilot works on one ticket at a time: it takes the ticket at the top of **To Do** and carries it to Done before it starts the next. On a board that already has tickets under way, it finishes before it starts: it works on the most finished ticket, the top card of the rightmost column, until it is Done, then the next most finished, and only starts To Do tickets once nothing else is under way. That keeps tickets from piling up at Merging.

- It moves the ticket to **Planning**. The plan still waits for you: answer the agent's questions and approve the plan, which moves the ticket to In Progress as usual.
- When the agent's implementation turn ends, it moves the ticket to **Code Review**, or straight to **Merging** when no code review agent is chosen, its harness can't run, or the ticket was reviewed already.
- When the review finishes, it sends every finding to the ticket's agent. Once the agent's turn with the fixes ends, or if the review found nothing, it moves the ticket to **Merging**, which ends in Done by itself.

A strip under the header shows the ticket, the step it's on and how many tickets wait in To Do; To Do cards show their place in the queue. While its ticket waits for you (a question, a permission request, a failed review or merge, an error), autopilot waits too, and carries on once that's resolved. Backlog tickets are never started; drag a ticket to To Do to queue it, and up or down to reorder the queue. Only tickets that can plan (an installed harness and a connected model) can be queued. A ticket that can't start, or can't move on for a reason that won't pass by itself, switches the board back to Manual with a notification saying why; an Orchestrator, another merge or a deletion at work only makes it wait. Switching to Manual stops the moves at once; the current ticket stays where it is. After a restart, as when switching Autopilot on, agents that are idle count as done with their step.

### Worktree setup

A fresh ticket worktree has only the repository's committed files: no `.env`, no `node_modules`, no fetched dependencies. The **wrench button** in the board's header opens the project's **Worktree setup**:

- **Files to copy from the main checkout**: one pattern per line, matched like `.gitignore` lines against the main checkout's ignored files and folders, as `git status --ignored` lists them. A pattern without a `/` matches at any depth (`.env*`), a leading `/` anchors it to the repository root (`/config/local.json`), and a trailing `/` matches folders only (`node_modules/`). Lines starting with `#` are comments. A `.worktreeinclude` file in the main checkout (the convention Claude Code and worktrunk use) adds its patterns to these; its `!` exceptions are ignored. Files are copied on several threads, keeping their modification times so builds reuse copied artifacts, and as copy-on-write clones that take no extra disk where the file system supports them (Btrfs, XFS, APFS, ReFS). Folders that hold another worktree of the repository are left out.
- **Setup script**: runs in the new worktree after the copies, for example `npm install` or `cargo fetch`.
- **Teardown script**: runs in the worktree before Girard removes it, when the ticket is done or deleted.

Scripts run with `sh -e` (Git for Windows' `sh` on Windows) in the worktree, so they stop at the first failing command. They get `GIRARD_MAIN_PATH` (the main checkout), `GIRARD_WORKTREE_PATH`, `GIRARD_BRANCH`, `GIRARD_BASE_COMMIT`, `GIRARD_TARGET_BRANCH`, `GIRARD_TICKET_ID`, `GIRARD_TICKET_TITLE`, `GIRARD_PROJECT_ID`, `GIRARD_PROJECT_NAME`, `GIRARD_HOOK` (`setup` or `teardown`) and `GIRARD_PORT`, a port from 10000 to 19999 that stays the same for the ticket and seldom matches another ticket's, for its dev servers. The ticket's agent gets the same `GIRARD_PORT`. For example: `cp "$GIRARD_MAIN_PATH/.env" . && npm install`.

Turn on **Use the repository's .girard/setup.sh and .girard/teardown.sh** to run those files from the ticket's checkout whenever the matching script field is empty, which shares the setup through the repository. It is off by default, because it runs committed code on every new ticket; turn it on only for repositories you trust.

While setup runs, the ticket's conversation shows its output as it comes and the card shows *Setting up worktree…*; the agent waits. **Stop** ends it. If it fails, the error shows on the card and in the conversation with **Retry setup**, which copies the files and runs the script again, and **Continue anyway**, which starts the agent with a note that setup didn't finish. Setup still running when Girard quits counts as failed.

A failing teardown keeps the worktree: the ticket stays in Merging (or pending deletion) with the error and its last output lines. **Retry merge** or **Retry deletion** runs it again, and **Remove anyway** removes the worktree without it. A teardown running longer than ten minutes fails.

After the teardown, a merge or deletion also stops while processes still run in the worktree (a dev server, a watcher, a shell in a terminal tab), rather than deleting the folder under them. The card and the error's notification get **Show processes**, which opens the canvas's Processes tab on the ticket; end them there, then **Retry merge** or **Retry deletion**.

### Pull requests

Turn on **Merge through pull requests** in the branch button's repository settings (applied with **Save**) to merge a project's tickets through GitHub pull requests from their `girard/…` branches, using your `gh` sign-in. Projects that leave it off merge directly as described above.

- **In Progress**: Girard gives the branch a `Start: <title>` commit if it has none (GitHub opens no pull request without one), pushes it and opens a draft pull request into the merge target. The description holds the ticket's request and approved plan, plus `Closes #N` when the ticket is synced with an issue. The agent is told to commit each finished piece of work and push the branch, never force-pushing, so the pull request follows the implementation. If GitHub can't be reached, a notification says so and the pull request opens when the ticket moves on.
- **Code Review**: the pull request is marked ready for review, and findings sent to the agent ask it to commit and push the fixes.
- **Merging**: the agent merges the target into the ticket branch, resolves conflicts, runs checks and pushes. Girard then pushes the branch again (never forced) and waits for the checks the target branch requires (by branch protection or rulesets), asking GitHub every 20 seconds while the card shows *Waiting for the pull request's required checks*. Other checks don't hold it up, and with none required it merges right away. Once they pass, it squash-merges the pull request as `<title> (#N)`, fast-forwards the Orchestrator, deletes the remote branch and removes the worktree.

When a check fails, the card shows which ones and **Retry merge** reopens the merge in the ticket's chat, telling the agent what failed. If GitHub refuses the merge, for example for a required review, the error shows with **Retry merge**. Checks that are still running after two hours, or a restart of Girard, also leave the card on **Retry merge**, which goes back to waiting. A pull request merged by hand on GitHub is picked up on the next try. The card's **#N** button opens the pull request. Once a ticket has a pull request, it merges through it even if the setting is turned off later.

### Code review

Moving an In Progress ticket to **Code Review** (drag it, or click **Move to Code Review**) starts a review by a separate agent. Choose the agent that reviews in **Settings → Agents → Code review**. It can use any harness and model, including the ticket's own. The reviewer runs as that agent, with its MCP servers, skills and sandbox, in the ticket's worktree in read-only plan mode, with no Girard tools. A reviewer chosen before reviewers were agents becomes a **Code Reviewer** agent. It runs its harness's own code review on the changes since the ticket branched from its merge target (committed, uncommitted and untracked):

- **Claude Code** runs `/code-review high`, aimed at `git diff <base>` and the untracked files, and reports its findings through its `ReportFindings` tool. It reviews the code only; the ticket's request and plan aren't passed to it. Correctness and security bugs are high severity, unless the review's verification pass rates them only plausible (medium); cleanups (simplification, efficiency, reuse…) are low.
- **Codex** runs its reviewer (`review/start`, also available as `/review` in any Codex chat) with the ticket's request, approved plan and untracked files as its instructions. Its P0 and P1 findings are high, P2 medium and P3 low.
- **Copilot CLI** runs `/review` with the same instructions, and Girard reads the issues from its code-review agent's report, with their severity (Critical and High are high).

A review whose findings Girard can't read counts as failed.

While it works, the card shows the review's progress and **Open review** opens the reviewer's conversation, where you answer any permission request; the sidebar lists it as **Code review** under the ticket's session too. When it finishes, its findings appear as a checklist in the ticket's chat, each with its severity. Uncheck the findings you don't want fixed, edit their text, or add your own with **Add finding**. **Send N to agent** sends the checked ones to the ticket's agent as one message, and it fixes them in the same chat. **Dismiss** sends nothing. Findings that arrive while the agent is mid-turn join the chat when the turn ends.

For a project that merges through pull requests, the review also marks the ticket's draft pull request ready for review (see [Pull requests](#pull-requests)).

A ticket gets one review. Once the findings are sent or dismissed, move it to **Merging** yourself (autopilot does both, see [Autopilot](#autopilot)); moving it while findings still wait dismisses them. A review that fails or is interrupted (for example by quitting Girard) shows **Retry review**, or the ticket can move on to Merging without one. The reviewer's conversation is deleted when the ticket reaches Done; what it used stays in the ticket's total, the usage archive and the analytics.

After an interrupted initial planning request, use **Resume planning** rather than automatically repeating a model request.

## Wake-up calls

**Wake-up calls** (Settings → Girard tools → Wake-up Calls) let an agent continue later. For example, after filing an onboarding request it can wait for the new hire to appear in HR systems. It calls `schedule_wakeup` with a time (`at`, in your time zone, or `in_minutes`) and a note to itself. At that time, Girard sends the note back as a *Wake-up call* message, which starts a turn. `list_wakeups` and `cancel_wakeup` manage pending calls. Calls are one-shot: to wait again, the agent schedules another. They are kept in `wakeups.json` in the app data directory and survive restarts. A call that falls due while Girard is closed or the computer is asleep arrives when Girard is running again, and its message notes the delay. Pending calls show an alarm clock on the sidebar row: its tooltip shows the next one, and its menu cancels them. Deleting a session drops its calls, and so does moving a ticket to Done.

## Automations

An automation runs an agent on a schedule, for example "every weekday at 9:00, triage new GitHub issues". Open **Automations** from the bottom of the sidebar's rail, or with **⌘K**, add one with **+** in its panel (expand the sidebar first if it's collapsed to the rail), and set:

- **Name**.
- **Project**: the agent runs in the project's folder with its Girard tools, as the Orchestrator does. **No project** runs it in a folder of its own, `~/.girard/automations/<id>`.
- **Schedule**: a cron expression in your time zone (minute, hour, day of month, month, day of week, or `@hourly`, `@daily`, `@weekly`, `@monthly`). **Presets** fills common ones, and the form shows the next three run times.
- **Instructions**: what the agent does on every run.
- **Enabled**: switch it off to pause the automation.

Clicking an automation opens its conversation, which collects every run under a *Scheduled run* header. Each run starts a fresh harness conversation, so the agent doesn't carry context from earlier runs. Pick its harness, model and mode with the composer's pickers, as in any chat. Because nobody watches a run, a mode that doesn't ask for permissions suits it best. The row shows when the next run is, or *Paused*. While a run is going it shows the run's status instead.

- If the previous run is still going or waiting for you when the next falls due, that run is skipped and the chat says so.
- If a run can't start (for example, no model is picked), Girard tries again twice over the next minute or so. Then it gives up until the next scheduled time and tells you.
- If runs fall due while Girard is closed, the automation runs once when Girard starts again, and its message notes the delay.

**Run now** in the chat header or the settings dialog starts a run outside the schedule. The settings dialog (the gear on the row or in the header) edits the automation and deletes it together with its chat. Removing a project also removes its automations. Automations are kept in `automations.json` in the app data directory.

## Providers and harnesses

A **provider** is where models come from; a **harness** is the agent CLI that does the work. They are independent: any harness can use any provider whose models it can reach, either natively or through Girard's local gateway.

| Provider | Sign-in | Claude Code | Codex | Copilot CLI |
|---|---|---|---|---|
| Claude subscription | `claude auth login` (browser) | native | – | – |
| ChatGPT subscription | Codex ChatGPT login (browser) | – | native | – |
| GitHub Copilot | GitHub device flow | via gateway | via gateway | native |
| AWS Bedrock | `aws sso login` (browser) | via gateway | via gateway | via gateway |
| OpenAI-compatible endpoint | base URL + API key | via gateway | via gateway | direct (BYOK) |

The gateway serves every model of a provider to every harness, whichever format the model is served in: Claude Code can use a model Copilot serves only through the Responses API, and Codex a Claude model. The two subscriptions stay with their own CLI: their sign-in belongs to Claude Code and Codex, and Anthropic and OpenAI don't allow it to be used from other clients.

- **Settings → Providers** shows each provider's account, status and models, with *Sign in*, *Sign out*, *Refresh*, and *Edit* / *Remove* for endpoints and Bedrock connections. Presets fill in common endpoints such as OpenRouter.
- **Add AWS Bedrock** connects to the Claude models in an AWS account: give it a name, an AWS profile and a region, and Girard uses that profile's credentials — the ones the [AWS CLI](https://aws.amazon.com/cli/) resolves, including an SSO role. *Sign in* runs `aws sso login --profile <profile>` and opens your browser; the row shows *Not signed in* once the token expires. Girard lists the Claude inference profiles the role can see (falling back to the foundation models, and then to a built-in list when the role may invoke models but not list them), and serves them to all three harnesses through the gateway: Claude Code's requests go to Bedrock as they are, and Codex's and Copilot CLI's are translated to Anthropic's format. Several connections can coexist, for different profiles or regions.
- **Settings → Harnesses** shows which CLIs are installed and which providers each one can use.
- **Settings → MCP servers** lists the MCP servers every harness gets: a local command (stdio) with environment variables, or a remote URL (streamable HTTP) with headers. Each can be switched off; changes apply to new sessions. Girard checks each enabled server by starting it briefly (or connecting to its URL) and listing its tools, and shows on its card whether it is connected, failed, needs sign-in, or isn't started. A remote server can sign in with OAuth instead of headers (such as Atlassian's `https://mcp.atlassian.com/v1/mcp` for Jira and Confluence): **Sign in** on its card opens your browser, see [MCP OAuth sign-in](#mcp-oauth-sign-in). **Settings → General** picks the appearance (system, light or dark), whether to show [desktop notifications](#features), and the canvas terminal's font: an autocomplete list of the installed monospace fonts, and a size from 8 to 32 px.
- **Settings → Marketplace** lists ready-made MCP servers from [uxsoft/girard-marketplace](https://github.com/uxsoft/girard-marketplace), such as GitHub, Playwright, Linear, Notion and Postgres. **Add** puts one under MCP servers. A server that needs a key or a path asks for it first, and keys go into the keychain. Girard keeps a shallow clone of the repository in `~/.girard/marketplace` and updates it when the tab opens. To add a server to the marketplace, open a pull request there.
- **Settings → Skills** lists the global skills, kept as `skills/<name>/SKILL.md` in Girard's data directory (`~/.girard/skills` by default), each with any supporting files (scripts, templates, reference documents) next to its SKILL.md. Every new session gets an index of the enabled skills it may use in its context and reads a skill's files when it fits the task, without being asked for permission (Claude Code through `--add-dir`; for Codex and Copilot CLI, Girard approves commands that only read the skills): project chats and tickets see them all, while agent presets see the ones they pick. Skills can be added, edited, renamed (supporting files move along), switched off and deleted there. With **Global Skills** on (Settings → Girard tools), agents list skills with `list_skills` and create or update them, supporting files included, with `save_skill`; deleting skills stays with you. A skill an agent creates is added to its agent preset's list, so it can use it until you untick it.
- **Sync** in Settings → Skills keeps the skills folder in a Git repository, to share skills between computers. **Connect** with a repository URL commits the local skills and merges them with the repository's (an empty folder takes the repository's as they are). From then on Girard commits and pushes changes a few seconds after they settle, fetches every five minutes, picks up edits made outside Girard within a minute, and pushes unsynced work on quit; it never force-pushes. When both computers changed the same files, Girard starts a **Skills sync** chat under Automations, working in the skills folder, and asks it to rebase and push; **Resolve in chat** asks again. Which skills are switched off, and the remote, stay per computer in `skills.json`. **Disconnect** stops syncing and keeps the history.
- **Settings → Agents** keeps agent presets: a name, an icon, a harness, model and effort, and the Girard tools, MCP servers and skills the agent may use. Each is a folder `agents/<folder>/` in Girard's data directory (`~/.girard/agents` by default) holding `config.json` and an optional `icon.svg` or `icon.png`, chosen with **Choose image…** (SVGs are rendered without scripts or external resources; PNGs are limited to 1 MiB and 4096 px). The folder is named after the agent when it is created and keeps that name through renames, so sessions stay linked. Pick an agent in the composer, the ticket form, or on a To Do ticket's card. The same picker's **Custom** entry opens, on hover, the providers, then each provider's models, then the harnesses that can run the model; pinned models come first, and each model's menu can pin or unpin it. An agent sets the harness, model and effort, which stay locked while the agent is picked (the mode stays free), and its icon replaces the harness logo on the session's sidebar row. Changing an agent applies its new model and effort to the sessions using it; a running agent restarts after its turn and resumes with the new limits. Switching a started session to another harness, directly or through an agent, starts a new harness conversation (after the current turn) whose first message carries the chat so far as context: the newest messages up to about 40,000 characters, with tool calls summarised in a line each. Changing an agent's harness switches the sessions using it the same way. If its agent is deleted, the session won't send until you pick another agent or none. The tab's **Code review** section picks the agent that reviews tickets in the Code Review stage.

  ```json
  {
    "name": "Code Reviewer",
    "harness": "codex",
    "provider": "chatgpt",
    "model": "gpt-5",
    "effort": "high",
    "girard_tools": ["list_sessions", "send_message", "browser"],
    "mcp_servers": ["github"],
    "skills": []
  }
  ```

  A list that is left out (**All** in the form) allows everything, including tools, servers and skills added later; an empty list allows nothing. `girard_tools` takes tool names, group ids for whole groups, and `browser` for the browser tools. Agents only narrow what settings allow: a tool, server or skill switched off globally stays off.

  **Isolation** runs an agent's sessions in a **sandbox** instead of directly on your computer (Linux and macOS, with [podman](https://podman.io/docs/installation)): pick one under **Sandbox** in its form, or **None**. Sandboxes are set up in Settings → **Sandboxes**, each a name, a runtime and a Dockerfile, kept as `config.json` and `Dockerfile` in `sandboxes/<id>/` in the app data directory. Any number of agents can share a sandbox: they share its image, while every session still gets a container of its own. A new sandbox starts from Girard's template, which installs every harness's CLI with npm on a small Debian image; the image must have the CLI (`claude`, `codex` or `copilot`) of each agent that uses it on its `PATH`. Saving a sandbox builds its image ahead of time, one build at a time, and Girard builds missing images when it starts, so a session's container starts in a fraction of a second. The sandbox form shows the build's status and log, with **Build**, **Rebuild** (every layer again, for newer CLIs) and **Cancel**; the sandbox's card shows the status and the agents using it, and each agent's card shows its sandbox's status. A sandbox can't be deleted while an agent uses it, and an agent whose sandbox is gone doesn't start rather than running unisolated. Images are named by their Dockerfile's content (`localhost/girard-sandbox-<id>:<hash>`), so an unchanged Dockerfile is never built twice.

  Each session gets a container of its own, started when it first sends: the harness, the session's canvas terminals and its ticket's worktree setup and teardown scripts all run in it, while Girard's own git operations stay outside. If the image isn't built yet, the conversation shows the build with **Stop**, and the message waits; it is never sent to a harness outside the container, and **Retry** or **Cancel** (the message goes back to the queue) follow a failed build. The container runs as you (`--userns=keep-id`), so files it writes are yours, and sees only the session's folder, the main checkout's git folder for a ticket worktree, the harness's sign-in folder (`~/.claude`, `~/.codex` or `~/.copilot`, read-write, so sign-ins, token refreshes and resuming work as outside), your git config, Girard's per-process files and the global skills its agent may use, each skill's folder on its own (read-only). A skill saved later shows up in the session's next container, and the session's skills index lists only the skills its container has. It also gets copies of the accounts the GitHub CLI is signed in to on your computer, so `gh` and https pushes through it work there as outside, with every account (`gh auth token --user`, `gh auth switch`) and the account a repository is pinned to: when the container starts, Girard reads them with `gh auth status` and `gh auth token` (from your keyring, which the container can't reach) and writes them to `hosts.yml` in a folder kept in memory (`GH_CONFIG_DIR=/run/girard/gh`), gone with the container. Accounts you sign in to later arrive in the session's next container. The sandbox form lists these mounts with their paths, and the network: switch off the git repository, git config, saved images, the global skills, the harness's sign-in folder (the agent then signs in inside the sandbox, kept in its home volume) or the GitHub CLI sign-in; the session's folder, Girard's files and the home volume are required. A session's container starts again with the new mounts the next time something runs in it. Its home folder is a podman volume per agent (`girard-home-<folder>`), so caches outlive containers and agents sharing a sandbox don't share them; the rest of your home folder isn't there. It shares your computer's network, so Girard's gateway and MCP server on `127.0.0.1` keep working; that also means the agent reaches local services as you do, and servers started in the sandbox listen on your computer's `localhost`, where the Browser and the agent's browser tools open them without any port forwarding. Girard's template also installs the GitHub CLI, from GitHub's own package repository (Debian's is too old for more than one account), and [mise](https://mise.jdx.dev), which the Launch button runs; inside a sandbox it trusts the session folder's mise config and installs the tools it asks for without asking. A sandbox's **Runtime** picks a rootless **Container** (crun) or a **MicroVM** (`--runtime krun`, with its own kernel; install `crun-krun`). Containers are removed with their session, after about 20 minutes with nothing running in them (the session starts a new one when it needs it), when Girard quits and when it starts again. On macOS, where Claude Code keeps its sign-in in the Keychain, a containerized Claude Code session gets the subscription's access token in its environment instead.
- The composer's **Custom** menu lists only models from connected providers, and only harnesses that are installed can be picked. The last harness and model used become the defaults for new sessions. The harness is fixed once a session has messages; the model can still change.
- Attach pictures and files to a message by pasting them, dropping them on the composer, or clicking **+** next to the pickers. Pictures are sent for the model to see (converted to PNG and scaled to at most 2000 px when needed, and kept under `images/` in the app data directory). Other files and folders are listed by path at the end of the prompt, for the agent to read with its own tools.

Secrets live in the system keychain (macOS Keychain, Windows Credential Manager, the Secret Service on Linux): the GitHub token under `dev.uxsoft.girard.github`, endpoint API keys under `dev.uxsoft.girard.provider.<id>`, MCP environment variable and header values under `dev.uxsoft.girard.mcp.<id>` (`mcp.json` only holds their names), and the Serper search key under `dev.uxsoft.girard.web_search.serper`. On macOS all of these are kept together in one Keychain item, `dev.uxsoft.girard.vault`, so a new build of Girard asks for Keychain access once instead of once per secret; secrets saved in their own items by earlier versions are moved into it the first time they are read. If macOS won't let Girard read the vault, because access was denied or because its prompt couldn't be shown (Girard was started over SSH, or the keychain is locked), Girard logs a warning, starts without those secrets and tries again at each launch. Start Girard from Finder or the Dock so macOS can ask, or delete the item in Keychain Access to stop the retries. Subscription sign-ins are owned by the CLIs themselves, as are AWS credentials: a Bedrock connection names a profile, and the AWS CLI keeps the token it signs in with.

Secrets reach the harnesses through the process environment or stdin, never the command line: Claude Code gets an `--mcp-config` file of `${GIRARD_MCP_…}` references it expands from its environment, Codex gets `-c` overrides naming variables (`env_vars`, `env_http_headers`), each named for its server (`GIRARD_MCP_…`; a `/bin/sh` wrapper gives a local server's variables back their own names), and Copilot CLI gets the servers over ACP. Because the values sit in the harness's environment, an agent's shell tool can still read them. Keep that in mind for agents you don't trust.

### Browser tools

With **Browser** on (Settings → Girard tools), every project session also gets Google's [chrome-devtools-mcp](https://github.com/ChromeDevTools/chrome-devtools-mcp) as the `browser` MCP server, connected to the canvas browser of its project. It needs Node.js: Girard runs it with `npx` (`GIRARD_NPX_PATH` overrides), and Settings shows whether the browser and `npx` were found. Agents open pages with `new_page`, which appear as canvas tabs marked with a bot icon, and inspect and drive them with the DevTools tools: snapshots, clicks and typing, scripts, console and network logs, screenshots, emulation and performance traces. An agent sees only the pages it opened, and popups those pages open; your own tabs and other sessions' stay hidden from it, and it can't close the browser. When an agent first connects, Girard reopens its saved tabs, or opens a blank one. Usage statistics and CrUX lookups are turned off.

chrome-devtools-mcp connects to Girard through a per-session token that it only accepts on its command line, so other processes of your user can read it there. It reaches only that session's pages, and changes every time Girard starts.

### Web search

With **Web Search** on (Settings → Girard tools), every project session gets the `girard` MCP tool `web_search`. It takes a query and an optional `max_results` (1–20, 10 by default) and returns the top results' titles, URLs and snippets; agents read pages with their own fetch tool or the browser tools. The group's settings pick where searches go:

| Provider | Needs |
|---|---|
| DuckDuckGo (default) | Nothing. Girard reads DuckDuckGo's HTML results page, which may turn searches away for a while when it suspects a bot; the agent is then told to try again or switch providers. |
| Serper (Google) | An API key from [serper.dev](https://serper.dev), entered in the group's settings and kept in the keychain under `dev.uxsoft.girard.web_search.serper`. |

The tool matters most for sessions on GitHub Copilot or an OpenAI-compatible endpoint. Claude Code's WebSearch and Codex's `web_search` ask the API to search server-side, which those upstreams don't do, so Girard starts Claude Code there with `--disallowedTools=WebSearch` and Codex with `web_search="disabled"`. With a Claude or ChatGPT subscription, the harnesses keep their own search as well.

### Microsoft 365 tools

With **Microsoft 365** on (Settings → Girard tools), sessions get `girard` MCP tools that reach Outlook, Teams, OneDrive and SharePoint through Microsoft Graph, with an Entra app you register in your own tenant. **Settings → Microsoft 365** walks through it:

1. Pick what agents may use: Mail, Calendar, Meetings & transcripts, Teams chats, Teams channels, OneDrive & SharePoint, People & presence, To Do & Planner and Microsoft Search.
2. Register an app in the Microsoft Entra admin center (single tenant is fine).
3. In **Authentication**, add the platform **Mobile and desktop applications** with the redirect URI `http://localhost` and set **Allow public client flows** to Yes. In **API permissions**, add the delegated Microsoft Graph permissions Girard lists for those areas (**Copy list**).
4. Paste the Directory (tenant) ID and Application (client) ID and **Sign in**. Girard signs in in your browser with PKCE on a loopback port, as a public client without a secret.

Meeting transcripts and recordings (`OnlineMeetingTranscript.Read.All`, `OnlineMeetingRecording.Read.All`) and channel messages (`ChannelMessage.Read.All`) need an admin's approval. When Entra asks for it, Settings shows the admin consent link (`https://login.microsoftonline.com/<tenant>/adminconsent?client_id=<id>`) to send to your IT admin, or turns those areas off. Common sign-in errors (an unknown client ID, public client flows off, a redirect URI that doesn't match) are explained there with what to change. Once connected, Settings shows who is signed in and a switch per area; an area turned on later asks you to sign in again for its permissions.

Only the tools of the areas that are on and signed in are offered. Reads run right away: search and list mail, read a message and its attachments, calendar events, free/busy and meeting times, a Teams meeting's transcript as speaker-tagged text, chats and channel posts, files (Word, PowerPoint and Excel files are converted to PDF and saved to a local file), people, the org chart, presence, contacts, To Do and Planner tasks, and `m365_search` across all of them. Drafts (`create_draft`, `reply_draft`) stay in your Drafts folder. Everything that sends, posts or changes something (sending mail, replying, moving or flagging, creating, changing, answering or cancelling events, Teams messages and posts, creating and updating tasks) shows a card in the chat with what it would do, and runs only when you approve it; declined calls tell the agent so.

The sign-in is kept in the keychain under `dev.uxsoft.girard.graph` (account `oauth`) and never reaches the harnesses; the app and areas are in `~/.girard/graph.json`. Tokens are refreshed before they expire, and once more when Graph turns one down.

Home's brief reads your day with these tools. A Home set up with Microsoft's Work IQ server before moves over to them the next time Girard starts: its agent gets the Microsoft 365 read tools instead of the Work IQ server, which stays in your MCP servers until you remove it.

### MCP OAuth sign-in

Remote MCP servers that use OAuth (set **Sign-in → OAuth in browser** in the server's form, or `oauth` through the agent tools) are signed in to from Girard rather than from each harness. **Sign in** on the server's card, on the request card of `request_mcp_sign_in`, or on the notice of a session that left the server out, follows the MCP authorization spec. Girard finds the server's authorization server (its protected resource metadata, or for older servers such as Atlassian's its origin's `/.well-known/oauth-authorization-server`). It then registers itself there as a public client and opens your system browser, where you sign in with your usual SSO. It waits up to five minutes for the redirect to a `127.0.0.1` loopback port, using PKCE (S256).

Girard registers under the form's **Client name**, `Girard` when it is left empty. Some servers only register the apps they list. Figma's `https://mcp.figma.com/mcp` is one, so for it the default is `Claude Code`, a name on Figma's list. If a server refuses to register Girard (HTTP 403), try another client name.

Some authorization servers don't let apps register themselves. Microsoft Entra ID, which [Work IQ](https://github.com/microsoft/work-iq-mcp)'s `https://workiq.svc.cloud.microsoft/mcp` signs in through for Microsoft 365, is one. For those, fill in the form's **Client ID** with a client registered there already, and **Redirect port** with the loopback port its redirect is registered on, such as `12798` (`"oauth_client": {"client_id": "…", "redirect_port": 12798}` in `mcp.json` or a marketplace entry). Girard then signs in as that client instead of registering, waits for the redirect at `http://localhost:<port>/`, and asks for `offline_access` too when the authorization server lists it, so Entra hands out a refresh token. Entra gets no `resource` indicator, since it reads the audience from the scope. The Marketplace's Work IQ entry fills all this in.

The tokens are kept in the keychain under `dev.uxsoft.girard.mcp.<id>` (account `oauth`) and never reach the harnesses or agents. Harnesses get the server as a URL on Girard's local server (`/oauth-mcp/…`, behind the same per-run bearer secret as the `girard` tools). There Girard adds the access token to each request and refreshes it shortly before it expires, or once the server turns it down. Sessions keep working past the token's lifetime. If the refresh token is no longer accepted, the card shows **Not signed in** and the session's notice offers **Sign in** again. Changing the server's URL, client ID or redirect port, turning OAuth off, **Sign out** and removing the server forget the sign-in.

### Agent-managed MCP servers

With **MCP Servers** on (Settings → Girard tools), agents set up the global MCP servers every session gets through `girard` MCP tools.

| Tool | What it does |
|---|---|
| `list_mcp_servers` | Servers with their command or URL, which secret names have values (never the values), and any problem. |
| `create_mcp_server`, `update_mcp_server`, `delete_mcp_server` | Propose a change. Nothing changes until you click **Allow** on the card in the chat. |
| `request_mcp_secrets` | Asks you for secret values in masked inputs. **Save** stores them in the keychain. |
| `request_mcp_sign_in` | Asks you to sign in to an OAuth server. **Sign in** opens your browser; the call waits until you've signed in, and the agent never sees the tokens. |
| `test_mcp_server` | Starts the server with its secrets and lists its tools. On failure it returns the error and the end of the server's error output, with secret values replaced by `[secret NAME]`. |

Agents name secrets (`GITHUB_TOKEN`, `Authorization`); you type the values into the card. They go straight to the keychain and are never written to the transcript or returned to the agent, which only learns which names are set. Change cards show what would change, including the command or URL the secrets will be sent to. The agent's tool call waits for your answer for up to 55 minutes (Girard raises Claude Code's and Codex's MCP tool timeouts to an hour; Copilot CLI has no setting for it, so a long wait there may time out). After an approved change, the session's harness restarts after its turn, so the server's tools arrive from its next turn.

On Linux without a Secret Service (no GNOME Keyring, or KWallet without its Secret Service enabled), secrets fall back to files encrypted by `systemd-creds` (systemd 256 or later), and failing that to the kernel keyring: in memory only, forgotten on reboot. Settings shows a warning when that happens. Keys saved by versions before the Secret Service switch were in the kernel keyring and need to be entered again.

With **Computer Use** on (Settings → Girard tools, on by default), agents can see your screen and drive the mouse and keyboard of the apps you approve, through `girard` MCP tools: `list_apps`, `request_computer_access`, `screenshot`, `click`, `move_mouse`, `drag`, `scroll`, `type_text`, `press_keys` and `stop_computer_use`. Nothing happens until you click **Allow for this task** on the card naming the apps; terminals and IDEs, file managers and system settings are flagged there. One session at a time controls the computer, until its turn ends, it stops, it idles for 5 minutes or you stop it. While it runs, a strip with **Stop** shows in its chat, a pill stays above every other window, its sidebar row carries a monitor mark, and desktop notifications mark the start and end. Any click or key in Girard stops it first. On macOS, Windows and X11, other apps' windows are black in screenshots and out of reach; Wayland doesn't let Girard see them, so there approval covers the whole desktop and goes through the desktop's own remote control dialog. See [docs/computer-use.md](docs/computer-use.md).

## Features

- **Modes** – each harness exposes its own permission modes (for Claude Code: *Manual*, *Accept edits*, *Plan*, *Auto*). Tool calls that need permission show Allow / Always allow / Deny cards, and plans can be approved into any non-plan mode.
- **Multi-session sidebar** – a rail of projects with live status, and a panel of the chosen project's sessions grouped by what they need from you (Needs you, Working, Idle), which you can search. Collapsed to the rail, clicking a project opens a menu of the same sessions and its Kanban board, so you can go straight to one. Flags mark sessions to come back to (right-click → **Flag**), transcripts persist as JSON, and conversations resume across restarts.
- **Desktop notifications** – when a session finishes its turn, needs your input (a permission, a question or a plan to review) or stops with an error, Girard shows a system notification with the session's name and the first line of its reply or what it's waiting for. It stays quiet about the conversation you're looking at while Girard's window is focused, and about Done tickets. Switch them off in Settings → General.
- **Keyboard navigation** – **⌘⇧]** / **⌘⇧[** (**Ctrl+Shift+]** / **Ctrl+Shift+[** elsewhere, or **⌘⌥↓** / **⌘⌥↑**, **Ctrl+Alt+↓** / **Ctrl+Alt+↑**) move to the next or previous session in the sidebar's panel, wrapping around; **⌘⌥1**–**⌘⌥9** (**Alt+1**–**Alt+9**) open the first to ninth session from the top of the panel; **⌘1** (**Ctrl+1**) opens Home and **⌘2** (**Ctrl+2**) opens All Boards; **⌘J** (**Ctrl+J**) puts the cursor in the message box. They're also in the **Go** menu. Outside macOS, a focused terminal keeps Ctrl+J for the shell; the session keys still work there.
- **Command palette** – **⌘K** (**Ctrl+K** elsewhere) switches project and searches every session and ticket, plus actions such as New ticket, New automation, Run an automation now, Open terminal and Open settings. Projects come first, the last one you were in at the top, so **⌘K** then **Enter** goes back to it; a project named like what you type stays on top. The search is fuzzy (`nt` finds *New ticket*), recently opened items come next, and it works from the keyboard: **↑**/**↓** to move, **Enter** to go, **Esc** to clear the search and then close. Choosing a ticket opens its session, or its form while it is still To Do; choosing a project shows it in the sidebar and reopens the session you last had open there, or its Kanban board, which **⌘⇧K** (**Ctrl+Shift+K**) opens for the conversation's project. Outside macOS, a focused terminal keeps Ctrl+K for the shell.
- **Canvas** – a collapsible right-hand panel (**⌘⇧B** / **Ctrl+Shift+B**) with per-project tabs for tools such as diff, files, markdown, browser and terminal. The **Markdown viewer** shows files agents open with the `girard` MCP tool `open_markdown` (Settings → Girard tools → Canvas): GitHub-flavoured Markdown, tables, highlighted code, Mermaid diagrams and LaTeX math, reloaded as the file changes. The **Diff** viewer shows the uncommitted changes of what the canvas belongs to (the ticket's worktree from a ticket session, the project folder from the Orchestrator or the board): staged and unstaged edits against HEAD plus untracked files, file by file with old and new line numbers and syntax highlighting. Click a file to fold it, open it in its default app from its header, and the diff refreshes while it's shown. The **Terminal** runs your shell (`$SHELL`) in the directory of what the canvas belongs to: the ticket's worktree from a ticket session, the project folder from the Orchestrator or the board. It supports colors, mouse input for programs like vim and htop, selection with **⌘C/⌘V** (**Ctrl+Shift+C/V** elsewhere), **⌘/Ctrl-click** on links, **Shift+PageUp/PageDown** scrollback, and the tab takes the title the shell sets. Outside macOS, Girard's Ctrl shortcuts (Ctrl+B, Ctrl+K, …) go to the shell while a terminal has focus. Closing the tab, or `exit`, ends the shell; terminal tabs aren't restored after a restart. Its font and size are set in Settings → General and apply to open terminals right away. The **Launch** button (▶) in a conversation's header runs `PORT=<port> mise run dev` in a terminal tab in the session's folder, on a free port Girard picks, inside the session's sandbox when its agent has one, and opens `http://localhost:<port>` in a Browser tab once something listens there; clicking it again shows that terminal. When the project has no `dev` task, it asks the session's agent to set one up that listens on `$PORT`. The **Browser** shows web pages: type a URL or search terms in the address bar (host names get `https://`, `localhost` and `127.0.0.1` get `http://`, anything else searches DuckDuckGo), use back, forward and reload, and click, scroll and type in the page, with **⌘C/⌘X/⌘V** (**Ctrl+C/X/V** elsewhere) through your clipboard, **⌘L**/**Ctrl+L** for the address bar and **⌘R**/**Ctrl+R**/**F5** to reload. Page dialogs appear in a bar above the page, file inputs open the file picker, and downloads go to your Downloads folder. Pages run in Chromium embedded in Girard ([CEF](https://bitbucket.org/chromiumembedded/cef), through the [`gpui_web`](https://github.com/uxsoft/gpui-web) crate), shipped with the app: nothing to install. On Wayland, macOS and Windows the page is composited by the system under Girard's window rather than copied into it, so it scrolls and animates at the display's refresh rate, text stays sharp at any scale, and Girard's menus and popovers still draw over it; on X11 frames are copied through the CPU. Right-clicking the page opens Girard's own menu (back, forward, reload, copy and paste, links in a new tab). Each project and standalone session has its own profile under `~/.girard/browser/cef`, so sign-ins persist per project; removing the project deletes its profile. Chromium runs without its sandbox: pages run in separate processes as usual, but those processes aren't confined by the OS sandbox, so a renderer exploit would run with your user's rights; open pages you'd trust in a regular browser. Pages resolve host names through the system, not Chromium's own DNS client or DNS-over-HTTPS, so VPN and zero-trust clients that route by DNS (such as Zscaler) apply to them as to other apps; and they may reach addresses on your local network, which Chromium would otherwise ask about with a prompt Girard can't show (behind such clients, public services can resolve to these addresses). The user agent is Chromium's standard one. Browser tabs reopen their page after a restart. **Files** shows the same folder as Diff and Terminal as a tree: folders first, files changed since the last commit marked with their git status (M, A, R, U, `!` for conflicts) and folders with changes inside marked with a dot, git-ignored files dimmed, and `.git` hidden. It reloads while it's shown. Click to select and open or close folders, double-click (or **Enter**) to open a file in a canvas tab (Markdown rendered and pictures shown in the viewer, any other text file in the editor), and use the arrow keys to move around. Right-click for Open in default app, Attach to message, Reveal in Finder, Copy path and Copy relative path, plus New file, New folder, Rename (**F2**) and Move to Trash (**Delete**, after confirming); the toolbar has New file, New folder, Collapse all and Refresh. Renaming a file keeps its open tab. The **Editor** edits text files with line numbers, syntax highlighting and search (**⌘F**/**Ctrl+F**); **⌘S**/**Ctrl+S** or **Save** writes the file, but only over the version it opened. It follows the file while it has no unsaved edits; when the file changes on disk under unsaved edits, it offers **Reload from disk** or **Overwrite with mine**. Tabs with unsaved edits show a dot and ask before closing. Markdown tabs have **Edit source** to edit the document in the same editor, which also edits Dockerfiles, worktree scripts and skills in Settings. **Processes** lists what the project's tickets and sessions have running, grouped by ticket (its session, reviewer, worktree scripts and anything running in its worktree), by the Orchestrator and other sessions, and the rest of the project folder, with each process's command, pid, memory, uptime and folder, children under their parent. Girard finds a session's processes wherever they run by `GIRARD_SESSION_ID`, which its harness and Launch terminal pass to everything they start (worktree scripts get `GIRARD_TICKET_ID`). A tagged process Girard no longer runs, because its agent was killed or an earlier Girard started it, is marked **Orphan**, as is anything left in a deleted ticket's worktree. **✕** ends a process and what it started (SIGTERM, then SIGKILL after three seconds), **Kill all** a group except its agents (stop those with their session), and **Kill orphans** every orphan; the last two ask first. Commands of sandboxed sessions run in their container and aren't listed. Stopping a session, restarting its harness or deleting it ends everything its agent started on your computer, not just the agent itself.
- **Find in conversation** (**⌘F** / **Ctrl+F**, or the search button in the header) – searches messages, replies, thinking and tool calls, highlights every match and steps through them with Enter / Shift+Enter (or **⌘G** / **⌘⇧G**, **Ctrl+G** / **Ctrl+Shift+G**), opening collapsed rows as needed. *Aa* matches case.
- Streaming markdown with Mermaid diagrams (```` ```mermaid ````) and LaTeX math (`$…$`, `$$…$$`), collapsible thinking and tool-call rows, question cards, per-turn time/turns/tokens footer.
- **Copy as Markdown and HTML** – copying text selected in a conversation or a canvas Markdown tab puts its Markdown on the clipboard together with an HTML rendering, so tables, lists and formatting survive pasting into documents, mail and chat apps, while editors and terminals get the Markdown. Messages, thinking and tool calls copy as written.
- **Task list** – while an agent works through a task list, a card above the composer shows its progress and the step in progress; click it to see every item. It follows Claude Code's `TodoWrite` and `TaskCreate` / `TaskUpdate`, Codex's turn plan and Copilot CLI's plan (the last two are recorded as `TodoWrite` calls in the transcript), and hides once everything is done and the agent is idle.
- Click any image in a conversation (an attached picture, a tool's screenshot, a Markdown image on a line of its own, or a Mermaid diagram) to open it in a viewer that fills most of the window. Scroll to zoom around the pointer, drag to pan, double-click (or press **1**/**0**) to switch between actual size and fit, and use **←**/**→** to step through every image in the conversation. Esc or a click outside closes it.
- **Automations** – agents that run instructions on a cron schedule, each with its own chat in the sidebar (see [Automations](#automations)).
- **Wake-up calls** – agents schedule a message to themselves with the `girard` MCP tool `schedule_wakeup` and pick their work up again when it arrives (see [Wake-up calls](#wake-up-calls)).
- **macOS dictation** – every text field accepts system dictation (the dictation shortcut or *Edit → Start Dictation…*) and *Edit → Emoji & Symbols*. Dictation only works in an app bundle, so a bare binary (`cargo run`, `target/*/girard`) relaunches itself from `Girard Dev.app`, which it creates next to itself.

## Architecture

```mermaid
flowchart LR
  UI[GPUI app<br/>sidebar · transcript · composer · settings] --> H[Harness trait<br/>Claude Code · Codex · Copilot CLI]
  UI --> PR[Provider trait<br/>Claude · ChatGPT · Copilot · OpenAI-compatible]
  H -->|native auth| Vendor[Anthropic / OpenAI / Copilot]
  H -->|Messages · Responses · Chat| GW[Local gateway<br/>127.0.0.1:random]
  PR -->|Upstream| GW
  GW --> Up[api.githubcopilot.com<br/>or endpoint base URL]
```

| Crate | Purpose |
|---|---|
| `agent_core` | Shared vocabulary: `HarnessKind`, `ProviderKind`, the `route(harness, provider)` compatibility matrix, the `Harness`/`AgentProcess` traits, models, modes, and the agent event stream. |
| `providers` | The `Provider` trait (sign in/out, connect → account + models + optional gateway `Upstream`), the five implementations, the endpoint and Bedrock `Registry`, and `launch`, which turns a provider connection plus a route into a harness `Binding`. |
| `secrets` | The OS keychain (`keyring`), with Linux fallbacks to `systemd-creds` encrypted files and the kernel keyring. |
| `copilot_auth` | GitHub device-flow login, keychain storage, Copilot token exchange/refresh, user and model listing. |
| `bedrock` | One AWS profile and region: credentials through the AWS SDK, `aws sso login`, Claude model discovery, and `InvokeModel` with Anthropic's own request body. |
| `gateway` | The local gateway (secret-protected). Serves `/v1/messages`, `/v1/responses` and `/v1/chat/completions` for every connected upstream. A request passes through when the upstream serves the model in the client's format; otherwise its format's codec (`wire`) decodes it into a wire-neutral representation (`ir`) and another codec encodes it in a format the upstream serves, preferring Messages for Claude models and Responses for the rest, and the answer comes back the same way, streamed or whole. Each format has one codec, so a harness speaking a new format needs only a codec for it. Signed reasoning (Anthropic's thinking signatures, OpenAI's encrypted reasoning) crosses formats inside the other format's opaque field, so a tool loop keeps its reasoning. Upstream rejections are repaired and retried on every route. An upstream that isn't a plain HTTP endpoint (Bedrock) answers the request itself through `Upstream::send`. |
| `claude_harness` | Drives `claude -p` in stream-json mode: permission prompts over the control protocol, interrupt / set-model / set-mode. |
| `codex_harness` | Drives `codex app-server` (JSON-RPC). |
| `copilot_harness` | Drives `copilot --acp` (Agent Client Protocol). |
| `web_search` | The search providers behind the `web_search` tool: DuckDuckGo's HTML page and Serper's API. |
| `girard` | The GPUI application, including `ProviderHub` (provider status and the gateway) and the settings dialog. |

Through the gateway, Claude Code is configured with a private `--settings` file (so a user's own `~/.claude/settings.json`, e.g. Bedrock config, can't override it) and the `ANTHROPIC_DEFAULT_*_MODEL` variables. Codex gets a `model_provider` override. Each harness is spawned with the gateway's key, made once per launch.

## Configuration

| Variable | Meaning |
|---|---|
| `GIRARD_CLAUDE_PATH` / `GIRARD_CODEX_PATH` / `GIRARD_COPILOT_PATH` | Paths to the harness binaries (otherwise PATH and common mise/npm/native install locations are searched). |
| `GIRARD_AWS_PATH` | Path to the `aws` CLI, which a Bedrock connection signs in with. |
| `GIRARD_GITHUB_TOKEN` | GitHub OAuth token to use instead of the keychain (must be a Copilot-enabled token from the device flow). |
| `GIRARD_DATA_DIR` | Overrides the directory for all Girard config and app data (default: `~/.girard`). |
| `GPUI_WEB_PRESENTER=cpu` | Draws canvas browser pages through the CPU instead of compositing them under the window (troubleshooting). |
| `GPUI_WEB_RENDER_NODE` | The GPU (`/dev/dri/renderD…`) Chromium renders on in Linux; `none` lets Chromium pick. By default it uses the compositor's GPU, or another Mesa GPU when that one is NVIDIA's. |
| `GIRARD_NPX_PATH` | The `npx` that runs the agents' browser tools. |
| `GIRARD_PODMAN_PATH` / `GIRARD_KRUN_PATH` | The `podman` that runs isolated agents, and the `krun` runtime MicroVMs need. |
| `RUST_LOG` | Log filter, e.g. `girard=debug,providers=debug,gateway=debug`. |
| `GIRARD_PERF=1` | Logs a startup timeline, per-second render and work counts, timed spans and memory use under `girard::perf` (see [docs/performance.md](docs/performance.md)). |

When stdin isn't a terminal (started from the Dock, Finder or an app launcher), Girard first runs `$SHELL -l -i` once and takes its environment, with a 5-second limit. Started from a terminal, it keeps the terminal's environment.

Girard stores settings, providers, MCP configuration, agents, sessions, tickets, worktrees, images, browser profiles, caches, runtime files, and logs under `~/.girard`. If the home directory cannot be resolved, it uses `<temp_dir>/.girard`.

The log goes to stderr and to `~/.girard/logs/girard.log` (rotated at 10 MB, three old files kept). The file keeps `info` and above unless `RUST_LOG` asks for more, since debug logs can quote the agents' output. Panics go to `~/.girard/crash.log`. Every five minutes the log notes how much memory Girard and its sessions use, and names the sessions (and session containers) using the most when the computer runs low. If Girard didn't quit cleanly last time and no panic was recorded (killed for memory, say), the next launch says so.

On Linux, each agent that runs on this computer (not in a container) starts in a systemd user scope of its own (`girard-agent-<girard pid>-<id>.scope`, via `systemd-run --user --scope`) with a soft memory limit of 8 GB (`MemoryHigh`). When memory runs out, the kernel or systemd-oomd then ends that agent and what it started rather than Girard with every session. The scopes are bound (`BindsTo`) to Girard's own unit, so they stop when it is killed, and the next launch stops any left behind by a Girard that is gone. Helpers such as MCP server checks stay in Girard's cgroup. The session says the agent was killed and resumes the conversation with the next message. Without a systemd user manager, agents run in Girard's own cgroup as before.

## Development

```sh
mise run check            # clippy
mise run test             # unit tests, with cargo-nextest (docs/testing.md)
mise run fake-upstream    # offline fake Anthropic API on :8765
mise run dev              # app wired to the fake upstream (no sign-in needed)
mise run perf <base-ref>  # headless benches on <base-ref> and this tree, compared in target/perf/compare.md
cargo run -p claude_harness --example claude_smoke -- --fake http://127.0.0.1:8765   # headless harness test
cargo run -p claude_harness --example claude_smoke -- --model claude-sonnet-4.5       # same, live via Copilot
```

[docs/testing.md](docs/testing.md) covers running the tests: nextest, one crate or test at a time, the opt-in suites, and the shared build caches (sccache and one CEF download) that keep new worktrees from building everything again.

`cargo test -p girard --release harness_live -- --ignored --test-threads=1` runs the live harness suite: every built-in feature, through a headless workspace, on the real harness CLIs and your own subscriptions (Claude Code by default; `GIRARD_LIVE_HARNESSES=claude,codex,copilot` for all three). `harness_live_report` compiles its outcomes into [docs/harness-integration.md](docs/harness-integration.md), which also covers the options.

The canvas browser's Chromium comes from [`gpui_web`](https://github.com/uxsoft/gpui-web), whose build downloads CEF. Where that can't be downloaded, build without it: `cargo build -p girard --no-default-features` (or `cargo test --workspace --no-default-features`). Everything but the browser works; browser tabs say it isn't built in.

Dev-only hooks (active only with `GIRARD_DEV_UPSTREAM`, which adds a *Dev upstream* provider): `GIRARD_DEV_PROMPT` auto-sends a prompt on startup, `GIRARD_DEV_AUTO_ALLOW` auto-approves permission prompts. `GIRARD_DEV_SETTINGS=<tab index>` opens Settings on that tab at launch.

For native UI screenshots on Linux with Vulkan available, run the opt-in headless rendering checks. `cargo test -p girard workspace_ui_preview -- --ignored` shows the sidebar with a project and Settings' General and Shortcuts tabs, at two window sizes, and writes screenshots to `target/workspace-ui-test/`.

`cargo test -p girard container_ui_preview -- --ignored` shows agents in sandboxes in Settings → Agents (their cards and the Isolation section) and Settings → Sandboxes (a build with its log, a ready image, the sandbox form with its mounts) and writes screenshots to `target/container-ui-test/`; `editor_preview` edits a Dockerfile in a canvas Editor tab and changes it on disk underneath (`target/editor-ui-test/`), and `container_card_preview` shows a session's container cards (`target/container-card-test/`). Tests leave podman alone unless `GIRARD_TEST_PODMAN=1` is set: `GIRARD_TEST_PODMAN=1 cargo test -p girard podman_runs_sessions_in_containers -- --ignored` builds a small image, starts a session container and runs commands in it (it pulls `alpine`).

`cargo test -p girard canvas_ui_preview -- --ignored` drives the canvas (toggle, add and close tabs, board view) and writes screenshots to `target/canvas-ui-test/`. `cargo test -p girard markdown_viewer_preview -- --ignored` opens a Markdown file with diagrams and math in the canvas, rewrites it, and writes screenshots to `target/markdown-viewer-test/`. `cargo test -p girard terminal_preview -- --ignored` opens a terminal tab running `/bin/sh`, types into it, enlarges its font and writes screenshots to `target/terminal-test/`. `cargo test -p girard diff_preview -- --ignored` opens a Diff tab on a repository with staged, unstaged and untracked changes, checks that a new file appears on the next refresh, and writes screenshots to `target/diff-test/`. `cargo test -p girard files_preview -- --ignored` opens a Files tab on a repository with a change, an untracked file and an ignored folder, expands folders, checks that a new file appears on the next refresh, and writes screenshots to `target/files-test/`. `cargo test -p girard image_viewer_preview -- --ignored` opens a conversation's Markdown image in the image viewer, steps back to a tool's screenshot at actual size and on to a Mermaid diagram, and writes screenshots to `target/image-viewer-test/`. `cargo test -p girard browser_preview -- --ignored` opens a Browser tab, clicks and types in a page, and writes screenshots to `target/browser-test/`; `cargo test -p girard browser_agent_tools -- --ignored` runs the real chrome-devtools-mcp through Girard and checks that an agent opens, sees and drives only its own pages (it needs `npx` and downloads the package on first run). Both need `cargo build -p girard` first, since Chromium runs its helper processes from the `girard` binary, and each must run on its own (one Chromium per process). The [`gpui_web`](https://github.com/uxsoft/gpui-web) repository has a minimal browser (`cargo run --example browser`) and the platform spikes described in its `docs/webview-spikes.md`.

## App icon and packaging

The icon's source is `crates/girard/assets/app/icon.svg`. `mise run icons` (needs `rsvg-convert` and ImageMagick) renders it into the committed files in `crates/girard/resources/`. Each platform picks the icon up differently:

- **macOS**: `mise run bundle` builds `Girard.app` with `AppIcon.icns`, made from `icon-macos-1024.png`. A plain `cargo run` runs from the generated `target/<profile>/Girard Dev.app`, which has no icon, so it shows the generic one.
- **Windows**: `build.rs` embeds `icon.ico` in the executable. That covers Explorer, the taskbar and the window.
- **Linux**: the window's app id is `dev.uxsoft.Girard`, and desktops look the icon up through the matching `.desktop` file. `scripts/install-files.sh <prefix> <binary>` lays out the binary, desktop entry, AppStream metainfo and icons. The packages and `girard-git` use it, and `mise run install-linux` uses it to install under `~/.local`. After that, dev builds get the icon too. X11 also receives the icon directly from the window.

Release files are built by:

- `mise run dmg`: `target/dist/Girard-<v>-macos-arm64.dmg`. Set `APPLE_SIGNING_IDENTITY` to sign with a Developer ID (hardened runtime), and `APPLE_API_KEY_PATH`, `APPLE_API_KEY_ID` and `APPLE_API_ISSUER_ID` to notarize and staple. Without them, the app is signed ad hoc.
- `mise run package-linux`: in `target/dist`, the `/usr` tarball, the `.deb` (needs `cargo install cargo-deb`) and the AppImage (downloads `linuxdeploy` into `target/tools`).

The Homebrew cask and the AUR PKGBUILDs are templates in `packaging/`. `scripts/render-packaging.sh` fills in the version and checksums.

## Releasing

Every push to master is released as the next patch version: `.github/workflows/bump.yml` runs `scripts/release.sh`, pushes its commit and tag, and starts the release on the tag. Pushes of a `Release v…` commit aren't bumped again.

`mise run release 1.2.3` bumps the workspace version by hand (for a new minor or major version; without a version it bumps the patch), adds the AppStream release entry, commits and tags `v1.2.3`. `git push --follow-tags` then starts `.github/workflows/release.yml`, which:

1. builds the DMG on macOS (signed and notarized) and the tarball, `.deb` and AppImage on Ubuntu 22.04,
2. publishes them with `SHA256SUMS` as a GitHub Release,
3. pushes `Casks/girard.rb` to [uxsoft/homebrew-tap](https://github.com/uxsoft/homebrew-tap) and publishes `girard-bin` and `girard-git` to the AUR.

It needs these repository secrets:

| Secret | For |
|---|---|
| `APPLE_CERTIFICATE_P12_BASE64`, `APPLE_CERTIFICATE_PASSWORD` | The exported *Developer ID Application* certificate. |
| `APPLE_SIGNING_IDENTITY` | e.g. `Developer ID Application: Name (TEAMID)`. |
| `APPLE_API_KEY_P8_BASE64`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID` | An App Store Connect API key, for notarization. |
| `HOMEBREW_TAP_TOKEN` | A token that can push to `uxsoft/homebrew-tap`. |
| `AUR_SSH_PRIVATE_KEY`, `AUR_USERNAME`, `AUR_EMAIL` | The AUR account that maintains the packages. |

Running the workflow by hand on a branch (*Actions → Release → Run workflow*) is a dry run. It builds everything and keeps the files as workflow artifacts. Without the Apple secrets, the app is signed ad hoc.

## Notes

- The Copilot API used by the gateway is the same one used by Copilot editor integrations; it is not a documented public API and may change. Use it within the terms of your Copilot subscription.
- Networks that intercept TLS are supported: HTTP uses the platform TLS stack (system trust store).
