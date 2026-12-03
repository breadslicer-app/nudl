# Breadslicer's UI kit

`theme.slint`, `icons.slint`, `controls.slint`, `dialog.slint` and
`framed-window.slint` are Breadslicer's
(`SoulCrafted-Slicer/apps/slicer-gui/ui/kit/`, SynrgStudio, AGPL-3.0-only),
copied as-is on 2026-11-15 so nudl looks like Breadslicer (again on 2026-12-03,
with `dialog.slint` for the start dialog, then `framed-window.slint` with the
app's own title bar, #90). Do not edit them
here: change Breadslicer and copy them again
(`scripts/sync_breadslicer_kit.sh`). What is nudl's own goes in `../main.slint`.

`framed-window.slint` is Breadslicer's window for every window but the main one;
the script points its icon at nudl's (`../images/nudl.png`), its one change. nudl
has no such window yet (its dialogs are drawn inside the main one), so nothing
imports it; the main window's title bar is in `../main.slint`.

`../../assets/fonts/NotoSans-Variable.ttf` (SIL OFL 1.1, `OFL.txt`) is the same
font Breadslicer bundles.
