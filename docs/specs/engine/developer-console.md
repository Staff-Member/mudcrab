# Developer console

Tracking: [#88](https://github.com/Mudcrab-Team/mudcrab/issues/88).

Backtick opens or closes the console; Escape closes it and leaves the cursor released.
Opening pauses virtual time and releases the cursor. Closing preserves a pre-existing pause and an active primary-window focus pause;
backtick restores prior cursor capture after the closing frame. Gameplay input remains blocked
while open and on the closing frame. Tab completes command names through the existing registry.

## Stdin control

`--stdin-console` accepts the same commands through standard input, without opening the
console UI. For visible sessions driven from a terminal, add `--always-active` so focus
pause does not stop physics, door transitions or time-driven animation while the game
window is unfocused. The bridge is opt-in and has no network listener.

## Player control

With `--stdin-console` these commands play the game through the same key, look and movement systems
as a person:

| Command | Effect |
| :--- | :--- |
| `Control on` / `Control off` | Gives the game its input without window focus, or ends that. The mouse of the user is not grabbed and does not turn the view. The other commands need it |
| `Press <key>[+<key>...] [seconds]` | Holds keys, or `mouseleft` and `mouseright`, for 0.1 seconds unless a time up to 60 is given. The log says when they are released |
| `Look <right> <up>` | Turns the view by degrees |
| `Face <reference> [distance]` | Puts the player before a loaded person or thing inside a building, 130 units away, and turns them to it. A distance below zero is behind it |
| `PlayerState` | One line of JSON: place, view, movement, pause, the door in front and the conversation |
| `Snap <png-path>` | Saves the next frame at once. `SceneShot` needs a settled scene and reports an error while the scene still loads. A second `Snap` before the first picture is taken is refused |

`Press` counts real seconds, so a key is also released while the game is paused. `Control off` and
the end of standard input release every key. Keys are named by their place on a US keyboard: `W`,
`5`, `F3`, `Space`, `Shift`, `Ctrl`, `Alt`, `Tab`, `Enter`, `Esc`, `Up`, `Down`, `Left`, `Right`.
`coc` and `coe` place the player; they are no movement test.

`coc` also enters interiors: the player arrives where the load door with the lowest id that leads into
the cell would put them. An interior that no load door leads into is refused, because the pack does
not carry COC markers. Leaving an interior, or going to another worldspace, uses the same fade and
landing as a load door. So does `coc` or `coe` to an exterior cell that is not loaded: the black
screen lifts the streaming limits that protect the frame rate, so the surroundings arrive in seconds.
The player keeps looking in the same direction.

To test without a window in the way, add `--hidden-window` to `--stdin-console`: nothing appears on
screen, the player walks and talks as usual, and `Snap` still takes pictures. `--start-minimized`
opens an ordinary window minimised, for a game that a person opens later; it draws nothing until
then, so `Snap` refuses.

## Reference selection

With the console open, left-click an object in the world above the overlay. The selection row
shows its placed reference FormID as eight uppercase hexadecimal digits, including leading zeros.
This is the reference's ID, not its base record ID or a Bevy entity number. Clicking a scene child
resolves the nearest ancestor carrying both `FormId` and `CellRef`; shared mesh assets and entity
names do not determine identity.

A yellow wire box encloses the selected reference's visible mesh descendants. Bounds follow
current global transforms, including moving clutter and render-origin rebasing. Highlighting uses
its own gizmo group on the placed-object layer, without changing materials or reflection views.
The box marks aggregate bounds, not a silhouette or a shader outline.

An empty world click clears selection. Clicking the console overlay preserves it. Opening-frame,
closing-frame, unfocused-window, settings-menu, and bug-report capture clicks do not pick objects.
Selection clears on close, reference despawn, or identity removal/change. Capture suppression
hides the highlight without releasing console input ownership or changing the selection.

Picking uses Bevy's on-demand CPU triangle ray cast against resident visible meshes in the main
camera's layers. Non-reference meshes can occlude references; synthetic objects without a source
reference do not receive an invented ID. The backend is not installed as a continuous mesh-picking
plugin. Objects whose CPU meshes are unavailable cannot be selected. Alpha-tested texture holes,
GPU skinning, morph deformation, and material-specific visibility are not evaluated by the CPU
ray cast; animated or translucent surfaces can differ from the rendered image. Native visual
qualification remains required.

## Issue #88 recommendation inventory

| Request | Status and boundary |
| --- | --- |
| Backtick, pause, cursor ownership, help, errors, extensible registry | Merged in [#123](https://github.com/Mudcrab-Team/mudcrab/pull/123); retained. |
| Taylor's command autofill recommendation | Merged in #123; retained, including short names and first-token completion. |
| Taylor's click, highlight, and reference-ID recommendation | Implemented locally here; CPU execution and native visual qualification still pending. |
| Screenshot and local diagnostic bundle, with path sanitation | Merged in [#243](https://github.com/Mudcrab-Team/mudcrab/pull/243); no duplicate reporting implementation. |
| Existing debug actions exposed as commands | `ToggleCollision` (`tcl`) and `ToggleCollisionGeometry` (`tcg`) exist. Debug tankard spawn/pickup/drop remain key-only (`Y`/`E`), an unfulfilled part of the original issue. |
| Cell travel | `CenterOnExterior` (`coe`) and `CenterOnCell` (`coc`) merged in [#124](https://github.com/Mudcrab-Team/mudcrab/pull/124). Active [#454](https://github.com/Mudcrab-Team/mudcrab/pull/454) owns travel guards; travel into and out of interiors and between worldspaces goes through the door crossing. COC markers and safe walk-mode arrival remain separate qualification/work. |
| Condition lists | `ConditionCoverage` and `EvaluateConditions` show what the condition evaluator answers; see [conditions](conditions.md). They are not Skyrim commands. |
| Dialogue | `Topics` lists what an actor can talk about, or its answer to a topic; see [dialogue](dialogue.md). It is not a Skyrim command. |
| Maintained Skyrim command inventory and eventual parity | Still incomplete. This table tracks #88's requests, not a complete Skyrim command catalog. Inventory, quests, scripts, arbitrary spawning, and remaining commands need their own scoped work. |
| Command history and quoted arguments | Listed as deferred in #123; current parser still splits whitespace and has no history navigation. These are follow-ups, not additional explicit Taylor recommendations in #88's discussion. |
| Idle console change detection | Active [#455](https://github.com/Mudcrab-Team/mudcrab/pull/455) owns it. Existing `ConsoleState` mutation behavior is unchanged here; selection uses a separate resource. |

The live discussion was inspected on 2026-10-31. Taylor owns this console follow-up; the old issue
assignment does not change that ownership. This slice does not close #88 or establish command parity.

## Validation scope

`console_selection::tests` supplies CPU meshes, camera data, visibility, and overlay layout without
starting a renderer or game. It exercises reference ancestry, nearest triangle hits, occlusion,
selection bounds, selection cleanup, overlay/HiDPI handling, pause/cursor transitions, capture/menu
suppression, and preservation of Tab completion. The existing physics closing-frame regression
also delivers a left click alongside the closing key to exercise the real gameplay recapture gate.
These tests need a managed isolated Cargo run. Native picking, actual UI layout, rendering, and
visual/performance acceptance are separate checks.
