---
title: Archivos de la SD por FTPS
milestone: M3 · Puente remoto y nudl en Android
labels: [puente, impresora]
depends: []
---
## Qué hacer
Listar, borrar y reimprimir archivos de la SD; bajar timelapses. El FTPS ya existe en `crates/send/src/ftps.rs`
(falta LIST/RETR/DELE).

## Dónde va (el puente, #17, ya está)
`Request::Files { printer, op: FilesOp }` (`List`, `Delete`, `Print`) es un stub en `crates/bridge/src/protocol.rs`.
Las descargas (timelapses) vuelven como frames de datos con el id del pedido (`crates/bridge/src/frame.rs`), igual
que las subidas de `print`. Reimprimir de la SD es `project_file` sin subir (`commands::project_file`).
