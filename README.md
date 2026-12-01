# hotkeys

Config in `~/.config/hotkeys/` → skhd.zig, Karabiner-Elements, Hammerspoon:

```
hotkeys.yaml       overview (docs); may also hold sections
skhd.yaml          skhd section (top level = its body)
karabiner.yaml     karabiner section
hammerspoon.yaml   hammerspoon section
alfred.yaml        Alfred workflow hotkeys
*.schema.json      editor schemas (yaml-language-server modeline in each file)
```

`hotkeys.yaml` lists the per-app files explicitly:

```yaml
include:
  skhd: skhd.yaml            # relative to hotkeys.yaml, or ~/...
  karabiner: karabiner.yaml
  hammerspoon: hammerspoon.yaml
```

Files not listed are ignored (with a warning if they sit next to it). A section lives in one place: an included file or inline in `hotkeys.yaml`, never both. `hotkeys split` moves sections out (checks the generated files stay identical first); `tidy`, `import karabiner` and `schema` edit whichever file holds the section; `edit` opens them all.

```
hotkeys              # build all targets (= hotkeys build)
hotkeys diff         # what would change
hotkeys check        # validate, find clashes; writes nothing
hotkeys list [query] [--via skhd] [--mode resize]
hotkeys list --ai "what opens a terminal?"   # aichat picks matching bindings + answers
hotkeys edit         # $EDITOR, then build
hotkeys tui          # browse, keyboard map, add/edit/delete, record keys, save, build
hotkeys tidy [-n]    # rewrite into short forms (ranges, then:, rule defaults); refuses if meaning changes
hotkeys schema       # hotkeys.schema.json + yaml-language-server modeline (nvim completion/checks)
hotkeys import skhd  # bootstrap yaml from skhdrc (+ Karabiner F-key relays)
hotkeys import karabiner [SOURCE] [--list] [--pick 1,3] [--rule text]
                     # add rules: gallery id, gallery/JSON URL, karabiner:// link, file;
                     # no SOURCE = local karabiner.json incl. profile settings
hotkeys convert to-yaml [karabiner.json]   # Karabiner rules -> YAML for karabiner.rules
hotkeys convert to-json [file.yaml]        # YAML rules -> Karabiner JSON
```

## Routing

The action picks the target; `via` overrides.

| action | default target | also allowed |
|---|---|---|
| `run: cmd` / `[a, b]` | skhd (Karabiner for hyper+comma/period) | karabiner (`shell_command`), hammerspoon (`hs.task`) |
| `mode: resize` | skhd | — |
| `send: cmd+left` | karabiner | skhd (only with `apps`), hammerspoon (`keyStroke`) |
| `lua: ...` | hammerspoon | — |
| `setup: ...` | hammerspoon, run once at load with `mods`/`key` (for modules that bind their own key, e.g. `require("vimouse")(mods, key)`) | — |

`in: mode` → skhd only. `apps` take names or bundle ids; each side gets what it needs (skhd: process name, Karabiner: bundle id, resolved via Launch Services).

## Ownership

- **skhd**: whole `skhdrc` generated.
- **Karabiner**: only rules whose description starts `[hotkeys]`, in the selected profile (or `karabiner.profile`). Hand/community rules untouched.
- **Hammerspoon**: `~/.hammerspoon/hotkeys.lua`; `init.lua` needs `hotkeys = require("hotkeys")` once. Written only when there are Hammerspoon binds.

Each write keeps one `<file>.hotkeys-bak`; unchanged files aren't touched.

Generated files say so: skhdrc and hotkeys.lua open with a "GENERATED FILE - DO NOT EDIT" banner naming the source YAML and a checksum, and `check`/`build` warn when one was edited by hand since the last build. karabiner.json can't hold comments, so the first managed rule is a never-firing one whose name is the warning (top of Karabiner's Complex Modifications list). Generated Karabiner rules go through `karabiner_cli --lint-complex-modifications` before anything is written. All three apps hot-reload their config.

## macOS-grabbed combos

macOS takes `hyper+comma` / `hyper+period` (sysdiagnose) before skhd or Hammerspoon see them. `run` binds on those go to Karabiner automatically (`shell_command`); `via: skhd` on them is an error.

Karabiner's `shell_command` starts with a bare PATH, so every Karabiner command gets `export PATH="<karabiner.paths>:$PATH"; ` prepended (default `~/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin`).

## Layout

```yaml
karabiner:   { target_path, profile, paths, rules, parameters, devices,
               fn_function_keys, simple_modifications, virtual_hid_keyboard }
hammerspoon: { target_path, remaps: [{ from, to, apps | unless_apps }], binds: [...] }
skhd:        { target_path, shell, paths, blacklist, modes: {...},
               groups: [ { name, in?, apps?, binds: [...] } ] }
```

## TUI

`hotkeys tui`: every binding in one table (search `/` — plain substring match; `Ctrl-S` sends the search text to aichat instead — filter by tool `f`), and a keyboard map answering "which keys are free with these modifiers?" (`c` cmd, `o` alt, `t` ctrl, `s` shift, `H` hyper, `n` none — from either pane; `M` cycles skhd modes; `Tab` focuses the map, hjkl or arrows pick a key) coloured by who owns each key: skhd, Hammerspoon, Alfred, Karabiner, or free. `Enter` on a free key binds it, on a taken one edits it. Forms cover skhd binds, Hammerspoon binds/remaps and Alfred hotkeys; `Ctrl-R` in a key field records the next key press (needs the kitty keyboard protocol; combos skhd/Karabiner already grab never reach the terminal). Forms open in vim normal mode (`h l 0 ^ $ w b e`, `x X D C s S`, `d`/`c` + motion, `dd`/`cc`, `j k` between fields, `q`/`Esc` close); `i a I A` enter insert mode (`←→`, `Home`/`End`, `Ctrl-A`/`Ctrl-E` move the cursor, `Esc` back to normal). `Enter` applies from either. Every change is checked like `hotkeys check` (conflicts included) before it's applied; `w` writes only the lists that changed, after confirming the files read back to the same config; `b` saves and builds. Karabiner rules are shown, edited in karabiner.yaml.

## AI search

`hotkeys list --ai "<question>"` and `Ctrl-S` in the TUI (after typing at `/`) send every binding (key, tool, mode, group, action) plus the question to [aichat](https://github.com/sigoden/aichat); the model returns the relevant bindings, most relevant first, and a one- or two-sentence answer. Nothing goes to aichat unless you ask that way. The TUI filters the table to those bindings and shows the answer under the detail pane; `Esc` clears it. `$HOTKEYS_AI_MODEL` picks the model (`aichat -m`), else aichat's default. The answer is the model's word: for "is this key free?" the keyboard map is the source of truth.

## Short forms

```yaml
skhd:
  groups:
    - name: focus space
      then: sketchybar --trigger window_focus        # appended to every run
      binds:
        - { key: 'alt+{x,z,c}', run: 'yabai -m space --focus {recent,prev,next}' }
        - { key: 'alt+{1..9}', run: 'yabai -m space --focus {}' }   # {} = the key's value
```

One `{a,b}` / `{1..9}` group per key; in other fields `{}` is the key's value and a same-length group is zipped with it. Shell braces (`{ a; }`, awk) are untouched: a group has no spaces and contains `,` or `..`.

`hotkeys tidy` produces these forms (and Karabiner rule-level defaults) automatically: `{}` ranges of any length, zipped lists only for up to 4 plain words. It writes only if every resolved binding and every expanded rule is unchanged.

## Karabiner rules in YAML

`karabiner.rules` takes Karabiner's complex-modification schema as YAML; anything from the Karabiner docs works unchanged. Each becomes a `[hotkeys] <description>` rule. Shorthands:

```yaml
rules:
  - description: caps_lock -> Hyper
    manipulators:
      - from: { key: caps_lock, modifiers: { optional: [any] } }   # key: expands to key_code + mandatory
        to: lcmd+lalt+lctrl+lshift                                 # string = one key event
        to_if_alone: escape
      - from: hyper+comma
        to: { shell: nvim x }        # shell_command with karabiner.paths on PATH
        apps: [Firefox]              # also unless_apps; -> frontmost_application_* condition
```

`type` defaults to `basic`. Rule-level `apps` / `unless_apps` / `conditions` apply to every manipulator; rule-level `optional` fills `from.modifiers.optional` where a manipulator doesn't set its own. Any raw Karabiner key_code works as a string (`to: vk_launchpad`). Profile settings use the same event shorthands (`{ from: caps_lock, to: lctrl }`); each one present in YAML replaces the profile's. A YAML rule with the same description as a hand-made Karabiner rule replaces it on build.

## Karabiner devices

```yaml
devices:
  - { name: Apple Internal Keyboard / Trackpad, keyboard: '1452:835', swap: [caps_lock, lctrl] }
```

`name` is a label (not written to karabiner.json; `tidy` fills it from connected devices, else vendor + product id), `keyboard: V:P` = `identifiers: { is_keyboard: true, vendor_id: V, product_id: P }`, `swap: [a, b]` = a->b and b->a first in `simple_modifications`.

## Alfred workflow hotkeys

```yaml
# alfred.yaml
hotkeys:
  - { workflow: com.alfredapp.vitor.bannerbegone, key: ctrl+backspace }
  - { workflow: Spotify Mini Player, slot: AE6160D1, key: hyper+f12 }   # slot: when a workflow has several
```

Alfred has no API for hotkeys; the [`alf`](../alfred_cli) CLI does the Alfred side: `hotkeys` reads slots with `alf hotkey list --all --json`, checks each change with `alf hotkey set … --dry-run`, and applies it with `alf hotkey set` (only `hotkey` / `hotmod` / `hotstring` of that trigger, then Alfred reloads the workflow). Input mode, related apps etc. stay as set in Alfred. `diff` / `build -n` show `old -> new` per slot. `hotkeys import alfred` writes alfred.yaml from the keys currently set; `check` reports keys set in Alfred but not listed, and Alfred keys take part in conflict checks. `alfred.cli` / `alfred.target_path` override the alf binary / prefs folder. Not managed: Alfred's own hotkeys (⌘Space, clipboard viewer).

## Hammerspoon remaps

`hammerspoon.remaps` (and `send` binds routed `via: hammerspoon`) compile into one `hs.eventtap`: exact-modifier match, original key swallowed, replacement posted (keyUp follows its keyDown), per-app via `apps` / `unless_apps`. `run` / `lua` binds use `hs.hotkey`. `hotkeys convert to-yaml` emits this form and only uses a shorthand when it expands back to identical JSON.

## Example

```yaml
groups:
  - name: apps
    binds:
      - { key: hyper+t, run: 'hs -c "hs.alert.show(os.date())"' }
      - { key: hyper+comma, run: kitty -e nvim ~/.config/hotkeys/hotkeys.yaml }
      - { key: ctrl+l, send: f6, apps: [Firefox] }
      - key: cmd+shift+u
        lua: |
          hs.alert.show("hi")
  - name: resize
    in: resize
    binds:
      - { key: escape, mode: default }
```

## Checks

Each section feeds only its own tool. `hotkeys build` / `check` stop with
"key conflicts (nothing written)" when one press would hit two owners:
skhd vs Hammerspoon binds/remaps, `karabiner.rules` vs any bind (Karabiner
fires first), or two `karabiner.rules`. Hand-made Karabiner rules not in
the YAML only warn.

- same press firing two bindings (left/right-aware; Karabiner clashes with every skhd mode since it runs first)
- unmanaged Karabiner rules (no condition, not passthrough) grabbing a managed combo
- per-backend limits (Hammerspoon can't do lcmd vs rcmd, skhd can't bind caps_lock, …)

Build: `cargo build --release && cp target/release/hotkeys ~/.local/bin/`
