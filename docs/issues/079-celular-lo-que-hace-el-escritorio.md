---
title: "Celular: lo que el escritorio hace y el celular no"
milestone: M3 · Puente remoto y nudl en Android
labels: [android, app]
depends: []
---
## Contexto
(No es de Bambu: Bambu Handy no corta.) Lo que el escritorio de nudl ya tiene.

## Qué falta
**Solo diseño** (el callback ya existe en `app.rs`):
- Editor Avanzado con búsqueda y borrar un override (`mode-changed`, `search-options`, `option-edited/reset`); la
  línea "N cambios ocultos" no lleva a ningún lado.
- Lista de objetos (seleccionar por nombre, filamento por objeto, aviso de fuera de la cama).
- Campos de rotar X/Y y tamaño en mm (`transform-edited` ya los toma).
- Slots de filamento (agregar, color, perfil, quitar, ciclo por objeto).
- Vista previa: el deslizador "Desde", el color por función/filamento y los gramos por slot.
- Salir de "apoyar en una cara" sin tocar un objeto (hoy bloquea el giro con un dedo).

**Con trabajo de plataforma:**
- Pincel de soporte táctil (forzar/bloquear/borrar sin botones del mouse, girar con dos dedos, sin hover).
- Guardar el proyecto donde el usuario lo encuentre (hoy va a la carpeta privada de la app).
- Agregar un modelo sin reemplazar el plato (el inbox abre siempre con `replace = true`, `android.rs`).
- Deshacer (con #68).
- Impresoras LAN directas sin la PC (`printer_off.rs`: sin `nudl-send` en Android).

## Criterio de aceptación
Cada punto con su captura `--phone --screenshot` y probado en el emulador; los de plataforma, en un celular real.
