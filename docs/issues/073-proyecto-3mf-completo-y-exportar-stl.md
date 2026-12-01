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

## Decisión: abrir un 3MF no cambia la configuración
La impresora, el filamento y el proceso que trae un 3MF ajeno (MakerWorld, #82, o cualquier otro) no se cargan
nunca, a propósito y para siempre: abrir un archivo no cambia la configuración del usuario. No hay pregunta de
"cargar los perfiles del archivo". Lo que sí se lee del 3MF: placas, objetos, colores, soportes pintados,
modificadores y ajustes por objeto.

## nudl hoy
`nudl_model::save_project` (`crates/model/src/project.rs`) guarda geometría, pintura de soporte, volúmenes, ajustes
por objeto y rangos, pero no los perfiles ni los slots de filamento; al abrir un 3MF solo se lee la geometría
(también en el celular, #25). No hay exportar STL/OBJ. Varias placas las hace otro trabajo en curso; aquí va lo que
cada placa lleva en el archivo.

## Qué hace falta
- Guardar en el proyecto de nudl el proceso, los filamentos y la asignación por objeto, para que Bambu Studio lo
  abra igual (eso es escribir, no leer: abrir sigue la decisión de arriba).
- Exportar STL/OBJ, de la selección o uno por objeto.

## Criterio de aceptación
Guardar en nudl y abrir en Bambu da el mismo proceso, filamentos y asignación por objeto; exportar STL de un objeto
da la misma malla que Bambu.
