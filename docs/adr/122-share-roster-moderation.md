# ADR 122 — Shared sessions have named participants and host moderation

- Status: Accepted
- Date: 2026-12-22
- Related: `crates/share/src/{protocol,host,tee,bridge,client}.rs`,
  `crates/winter/src/palette.rs`, the Cocoa, WinUI and GTK share surfaces,
  ADR 094, ADR 023

## Context

ADR 094 makes the host the authority for terminal input and gives each viewer
a canonical name and one of `Host`, `Driver` or `Viewer`. The current attach
path always requests `viewer`, duplicate names are already uniquified, and the
shells already have roster/role surfaces. There is no connected-user side
panel, kick/ban operation, or user-targeted palette command.

A display name is useful to people but is not an identity. The authenticated
endpoint is the stable key for moderation; names are sanitized and uniquified
only for display. Granting terminal input remains a consent decision owned by
the host.

## Decision

1. A joiner may supply a custom name in the attach surface. The default is
   `user@host` when the OS provides both values, with a `viewer` fallback. The
   host still sanitizes the request and assigns `name #2`, `name #3`, etc. when
   a name is already taken.
2. Kick and ban target the authenticated endpoint, not a display name. Kick
   sends `Bye`, closes the viewer's connection tasks, removes the viewer and
   broadcasts the roster. Ban also kicks the current viewer and refuses that
   endpoint for later joins in the same host session. Bans are session-scoped;
   stopping and restarting the host clears them. Existing `Bye`, `Error` and
   `Roster` messages are reused; no client-to-host moderation message is
   needed.
3. Each shell's share overlay gets a **Users** button beside **Copy ticket**.
   It opens a pane-bound side panel listing the host and viewers. Viewer rows
   offer a single typing toggle (**Allow typing** / **Revoke typing**), **Kick**
   and **Ban**. The panel refreshes from the existing roster events and closes
   or hides when its pane or session ends.
4. Write permission reuses `Role::Driver`. The host grants or revokes it per
   viewer and retains ADR 094's one-driver-at-a-time rule. Granting a new
   driver demotes the previous driver to `Viewer`; input is still refused at
   the host for non-drivers.
5. The command palette offers per-user **Kick** and **Ban** rows for the active
   shared pane. Those rows carry the pane and endpoint target rather than a
   bare, argument-less settings action. The side panel and palette use the
   same shell operation.

## Consequences

- Custom names and duplicate numbering need no wire change.
- Moderation needs host-side commands and connection cleanup; removing only a
  roster entry would leave the viewer's tasks running.
- The UI needs an explicit endpoint target. The existing shortened endpoint
  display must not be assumed to be a stable identity without verification.
- Multiple simultaneous writers are not introduced. A per-user write flag for
  concurrent drivers would require a separate decision and ADR amendment.
- Persistent bans across host restarts are not introduced; they would require
  a separate policy store.

## Alternatives considered

- **Use display names for kick/ban.** Rejected: names are labels and can be
  spoofed or reassigned; the endpoint is the authenticated identity.
- **Add bare `kick`/`ban` settings actions.** Rejected: the current command
  palette has no argument or selected-user context, so the action cannot know
  which person to moderate.
- **Allow every viewer to type.** Rejected by ADR 094's consent boundary and
  the existing single-driver arbitration rule.
- **Persist bans in the host profile.** Deferred: this is a separate policy
  decision, not required for session moderation.
