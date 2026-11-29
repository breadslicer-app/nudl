---
title: "Proyecto 3MF completo (perfiles y filamentos) y exportar STL/OBJ"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, modelo]
depends: []
---
## Bambu
`Format/bbs_3mf.cpp`: el proyecto guarda y lee `Metadata/project_settings.config` (proceso, filamentos y máquina),
los filamentos por objeto y parte, las placas (`Metadata/plate_N.json`, `model_settings.config`); al abrir uno,
Bambu pregunta si cargar sus perfiles. `Plater::export_stl` (STL/OBJ, de la selección o uno por objeto),
`Plater::export_gcode_3mf(export_all)`.

## nudl hoy
`nudl_model::save_project` (`crates/model/src/project.rs`) guarda geometría, pintura de soporte, volúmenes, ajustes
por objeto y rangos, pero no los perfiles ni los slots de filamento; al abrir un 3MF solo se lee la geometría
(también en el celular, #25). No hay exportar STL/OBJ. Varias placas las hace otro trabajo en curso; aquí va lo que
cada placa lleva en el archivo.

## Criterio de aceptación
Guardar en nudl y abrir en Bambu da el mismo proceso, filamentos y asignación por objeto (y al revés); exportar STL de
un objeto da la misma malla que Bambu.
