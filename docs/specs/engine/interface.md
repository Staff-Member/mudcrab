# The game's interface

Skyrim's menus and its display over the picture (HUD) are movies in its archives. The engine reads these movies and draws them
itself. It does not run their scripts: what a menu does is written in Rust, and the movie gives shapes, text, places and motion.

## Parts

| Part | Where | What it does |
|---|---|---|
| Reader | `crates/ui-movie` | Reads a movie, its fonts and the movies it takes parts from. Plays timelines. Knows nothing of the engine. |
| Screen | `crates/ui` | Holds what is open, and draws it on the graphics card. |
| HUD | `crates/engine/src/hud.rs` | Fills the parts of `hudmenu.swf` by their names. |
| Loading | `crates/engine/src/interface.rs` | Reads the movies on a thread of its own when the game starts. |

A loose file in the `Data/interface` folder replaces the one in an archive, as with the game's other files.

## Drawing

Everything on the screen is split into small pictures: a shape, a line of text, or a group with a shadow or a glow. Each is
painted once on the processor and kept on the graphics card. Its place, tint and mask are not part of the picture, so a compass
that turns or a message that fades needs no new painting. What changed is then laid into one picture of the size of the window,
and that picture goes over the finished frame. Colours are mixed in the steps of the screen (sRGB), because the movies were
made for that. While nothing changes, only the last step is done. Without anything visible there is no step at all.

`small_pictures_look_like_the_whole` and `the_graphics_card_shows_what_the_painter_paints` in `crates/ui/src/tests.rs` compare
the three ways (painted whole, split, and on the graphics card) on the movies of an installed game. Both are ignored without it.

The example `picture` of `ui-movie` paints any movie into a PNG file, and lists its parts with their names.

## The HUD so far

- The crosshair shows its state without an enemy.
- The prompt names what is looked at, with the picture of the key `E` on its left.
- The compass moves its strip with the view. How far a whole turn is, is measured on the strip: it shows north twice.
- Messages use the part `MessageText`, and objectives `ObjectiveLine`. Their timelines bring them in and out.

STAND-IN(#569): the meters, the markers on the compass, the names of found places and the detection eye are hidden.
They wait for the systems that fill them. The distance between key and words, and the height of a message, are not measured.
The key is always shown as `E`, also when the player has chosen another.

## Conversations

`conversation/screen.rs` fills `dialoguemenu.swf`. The list has eight rows, and the chosen topic is always in the fifth.
The arrows of the list show that there is more above or below. A click chooses the topic in a row, and the wheel moves the
list. The last words, after the player has the control back, are a subtitle of the HUD.

STAND-IN(#569): the list does not slide, the key that leaves has no picture, and topics that were already spoken about look
like the others. Whether the name of the speaker stands before a subtitle of the HUD is not observed.

## Things and containers

`things/bag/screen.rs` fills `inventorymenu.swf` and `containermenu.swf`, which have the same parts. On the left are the
shelves, one for each kind of thing, with the titles from the game's settings. Next to them are the things on the open
shelf. In both lists the chosen line stays in its row. A container shows its own shelves first and those of the player
below a line. Left and right move between shelves and things, `E` takes, puts away, reads, puts on or takes off, and `R` takes everything.
The card shows name, weight and value, and the damage or armour of the record. The bar shows weight and gold.

Words that begin with `$` come from `translate_english.txt`.

STAND-IN(#569): the chosen thing is not shown in space, its effects are not named, and damage and armour are those without
skills. Shelves without things are left out. Other languages than English are not chosen yet.
