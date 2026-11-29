---
title: "Menú Calibración: flujo, avance de presión, temperatura, retracción, VFA"
milestone: M1 · Paridad con Bambu Studio
labels: [calibración, app]
depends: [#48]
---
## Bambu
`libslic3r/Calib.cpp` (`CalibPressureAdvanceLine::generate_test`, `CalibPressureAdvancePattern`, torres) y
`GUI/Plater.cpp` `Plater::calib_pa`, `calib_flowrate`, `calib_temp`, `calib_max_vol_speed`, `calib_retraction`,
`calib_VFA`; el asistente en `CalibrationWizard*.cpp`. Arman el plato con modelos de `resources/calib` y G-code
por altura (temperatura, retracción, velocidad).

## nudl hoy
Nada: la única calibración es la casilla de flujo dinámico al enviar.

## Criterio de aceptación
Cada prueba arma el mismo plato que Bambu y su G-code coincide con el oráculo de Bambu del mismo plato (capas,
cambios de temperatura/retracción por altura, gramos ±1 %).
