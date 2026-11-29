---
title: "Ajustes: nombres y descripciones, comparar y guardar presets"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, perfiles]
depends: []
---
## Bambu
`GUI/Tab.cpp` (páginas y grupos con nombre y descripción de cada opción de `PrintConfig.cpp`), `Search.cpp`,
`UnsavedChangesDialog.cpp` / `DiffPresetDialog`, `SavePresetDialog.cpp` (guardar un preset propio que hereda del
sistema), `Preferences.cpp`.

## nudl hoy
Avanzado lista cada opción con la clave cruda como nombre (`settings.rs`), sin descripción ni grupos; los cambios
son overrides que no se guardan como preset; no se pueden comparar presets; las preferencias son solo idioma y
actualizaciones.

## Criterio de aceptación
Cada opción muestra el nombre y la ayuda de Bambu; guardar un override como preset propio da un `.json` que Bambu
importa igual (`nudl_profile::import`).
