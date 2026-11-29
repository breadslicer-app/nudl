---
title: "Pausa, cambio de color y G-code propio en una capa"
milestone: M1 · Paridad con Bambu Studio
labels: [motor, app, paridad]
depends: []
---
## Bambu
`libslic3r/CustomGCode.cpp` (tipos ColorChange, PausePrint, Custom, Template, ToolChange), guardados en
`Metadata/custom_gcode_per_layer.xml`; `ToolOrdering::assign_custom_gcodes` los pone en su capa y `GCode::process_layer`
escribe `machine_pause_gcode` (A1: `M400 U1`), el cambio de filamento (M600 o `change_filament_gcode`),
`template_custom_gcode` o el texto del usuario. En la app se agregan con el "+" del deslizador de capas
(`GUI/IMSlider.cpp`).

## nudl hoy
`crates/model/src/filaments.rs` `parse_custom_gcodes` solo usa los ToolChange en modo `MultiAsSingle`; pausas,
M600 y G-code propio se cuentan (`ColourInfo::other`) y se descartan con una nota. La app no puede agregarlos.

## Criterio de aceptación
- Oráculo de un 3MF con pausa a 5 mm, cambio de color a 7 mm y G-code propio a 9 mm: las mismas líneas en la misma
  capa, tiempo ±5 % (la pausa no suma tiempo, como en el estimador de Bambu).
- En la app: agregar y quitar desde el deslizador; Ctrl+S los guarda y Bambu los abre igual.
