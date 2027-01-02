# The design system of the desktop app

Status: current
Area: how the desktop app looks: type, spacing, colour contrast, icons, and the parts every screen is built from
Code: `apps/quire-desktop/src/design/`, `apps/quire-desktop/src/theme.rs`, `apps/quire-desktop/src/visual/`

## Why it exists

The app had 19 text sizes, 16 gaps, two rows of text tabs that wrapped onto three lines, and 51 colours across its ten palettes that were too faint to read. Each screen chose its own numbers, so each new screen drifted further. Now a screen chooses a name, and a test rejects a number.

## Tokens

`design/tokens.rs` holds every measure: `font`, `space`, `inset`, `radius`, `stroke`, `height` and `motion`. `sizes_and_spaces_come_from_the_design_tokens` (`design/rules.rs`) reads the source of every screen and fails on a number passed where a token belongs. Add a token only when no existing one is within two points of what the screen needs.

## Colour

A screen takes its colours from `theme::Palette`. Text uses `strong`, `text` or `muted`; `faint` is for marks that carry no words. `every_bundled_theme_is_legible` (`design/contrast.rs`) measures the WCAG 2.2 contrast of every bundled theme, light and dark: 4.5 to 1 for text, 3 to 1 for marks and focus rings. On a filled colour, `readable_on` picks black or white.

## Icons

`design/icon.rs` draws each icon as lines on a 16 by 16 grid, so it is sharp at any scale, takes the theme's colours, and adds no font or image to the download. An icon that stands alone always has a name: `icon_button` shows it on hover and gives it to screen readers.

## Parts

| Need | Part in `design/parts.rs` |
|---|---|
| A clickable line in a list | `row` |
| A button that is only an icon, or a row of them that switch a panel | `icon_button`, `icon_tabs` |
| An open note or file in the tab bar | `document_tab` |
| The title of a panel, with its actions | `panel_title` |
| The title of a group inside a panel or page | `section_title` |
| The one action a dialog is for; an action that loses something | `primary_button`, `danger_button` |
| A dialog | `dialog` |
| A group of related content on a page | `card` |
| Words that can be pressed, without the look of a button | `text_button` (`design/access.rs`) |
| A colour to choose | `swatch` (`design/access.rs`) |
| A place with nothing in it yet | `empty_state`: what belongs here, and how to start |

`row`, `icon_button`, `icon_tabs`, `document_tab` and `close_button` can be reached with the keyboard, show a focus ring, and announce a name.

## Keyboard and screen readers

egui gives its own buttons a name. What a screen draws itself, or a field whose label is a separate text, gets one from `design/access.rs`:

| What it is | What to add to its `Response` |
|---|---|
| A text field, a list to choose from, a number or a tick box without words of its own | `.named("Commit message")` |
| A drawn area that can be pressed | `.pressable(ui, "Open week 12", pal)`, which also draws the focus ring |
| One of several choices | `.choice(ui, "Teal", chosen, pal)`, which also says whether it is chosen |
| A graph, map, canvas or page to drag | `.drawing_surface("Map")` |

`everything_that_can_be_pressed_says_what_it_is` (`visual/accessibility.rs`) opens every screen and every dialog of `layout_samples` the way a screen reader sees them, and lists each control without a name or with a role that hides that it can be pressed.

## Looking at a change

`QUIRE_SHOTS=/tmp/shots cargo test -p quire-desktop photograph_every_screen` draws every screen and every dialog of `layout_samples`, light and dark, without a window or a graphics card, and saves one PNG each. `QUIRE_SHOT=settings` keeps the screens whose name contains `settings`, and `QUIRE_SHOT_SCALE=2` doubles the resolution. Without `QUIRE_SHOTS` the test does nothing. Put the pictures from before and after in the pull request.
