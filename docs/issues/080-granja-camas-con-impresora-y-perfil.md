---
title: "Granja: cada cama con su impresora y su perfil (solo escritorio)"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, placas, granja, idea]
depends: [#74, #76, #28]
---
## La idea
Para quien tiene una granja de impresoras: en un solo proyecto, cada cama tiene asignada **una impresora concreta**
(no un modelo: dos A1 son dos impresoras distintas) con su perfil (impresora, proceso, filamentos). Las camas de
una misma impresora se ven agrupadas en la vista 3D con un contorno (un polígono que las encierra) y el nombre de la
impresora. Por ejemplo, 16 camas en 4×4: las 4 primeras rodeadas por "A1 #1", otras dos por "A1 mini", el resto por
"P1S".

- **Cortar todas** genera los archivos de todas las impresoras de una vez, cada cama con el perfil de su impresora.
- **Enviar** ya trae la impresora correcta elegida; "Enviar todo" manda cada cama a su impresora.
- Solo en el escritorio, en el modo Granja (ver abajo): en el celular sería demasiado.

Bambu Studio no tiene esto: sus placas comparten una sola impresora y un solo perfil.

## Cómo encaja con lo que ya hay
- **Varias camas:** ya existen (layout, pertenencia, caché por cama, exportar y enviar una cama). La clave de caché ya
  es por cama, así que sumarle el perfil a la clave alcanza para cortar cada cama con el suyo.
- **#74 (ajustes por cama):** el modelo de datos por cama ya quedó preparado. Esto es su extensión natural: el
  "grupo" es un conjunto de ajustes por cama compartido por varias camas.
- **#76 (pestaña Dispositivo, AMS):** la lista de impresoras de la red y el mapeo AMS por impresora.
- **#28 (cola de impresión):** una impresora con varias camas necesita cola: imprime la primera y las demás esperan
  (o las sube a la tarjeta y avisa).

## Propuesta (a discutir)
- Un **grupo** = una impresora física (su id de la lista de impresoras, nunca el código de acceso) + su perfil.
  Cada cama pertenece a un grupo; una cama sin grupo usa la impresora y el perfil activos, como hoy.
- **Layout:** cada grupo ocupa un bloque de camas contiguas con el tamaño de cama de *su* modelo (un A1 mini es más
  chico). El contorno se dibuja alrededor del bloque, con el nombre en una esquina, como las etiquetas de cama.
- **Mover un objeto** a una cama de otro grupo lo revalida contra esa cama (tamaño, altura, filamentos).
- **Acomodar en la granja:** además de "acomodar todas", repartir objetos entre las impresoras **equilibrando el
  tiempo**, para que todas terminen más o menos a la vez. Es lo que más valor le da a una granja.
- **Exportar:** un archivo por cama, con el nombre de la impresora y de la cama, listo para la cola.
- **Proyecto:** el grupo de cada cama se guarda en el 3MF como metadato propio de nudl (Bambu lo ignora y abre las
  camas con su perfil único). Nada privado en el archivo: ni serie ni código, solo un id local y el nombre.

## Modo Granja
La primera pestaña de arriba pasa a tener dos opciones, **Preparar** y **Granja**, al lado de las vistas. Separar
los modos evita confundir (y no comparten datos: ver la decisión 6):
- **Preparar** es nudl como un slicer normal: una impresora y un perfil para todo el proyecto, como hoy.
- **Granja** cambia relativamente poco la UI, pero se nota que estás en ese modo. Ahí se agregan impresoras, cada
  cama tiene la suya y aparece todo lo de este issue.

## Decisiones (2026-11-29)
1. **Una cama puede cambiar lo que quiera**, filamento incluido. Al elegir una cama se cargan en la UI su impresora y
   sus ajustes, y se editan como hoy. El grupo da los valores de partida.
2. **Las camas se acomodan por impresora, en bloque:** cada impresora tiene su bloque de camas con su tamaño, rodeado
   por el contorno con su nombre.
3. **Todo en cola:** una A1 con 5 camas genera 5 archivos separados, que se imprimen uno tras otro (#28).
4. **Se pueden mezclar marcas** (Bambu + Klipper...) en una misma granja.
5. **El celular avisa:** la granja es para la PC. Si el celular abre un proyecto de granja, muestra un aviso
   (y lo abre en solo lectura: decisión 7).

6. **Los dos modos no se mezclan:** Preparar y Granja son dos espacios de trabajo separados, cada uno con su propio
   proyecto, sus camas y su estado (y su deshacer). Cambiar de modo cambia de espacio: no convierte nada ni pisa lo
   del otro modo. Cada modo guarda y abre solo lo suyo, y al volver está todo como se dejó. Un proyecto de Granja se
   guarda marcado como tal, y al abrirlo nudl pasa al modo Granja (y uno normal, al modo Preparar).
7. **En el celular, un proyecto de Granja abre después del aviso en solo lectura:** se ven las camas y su estado,
   sin poder editarlas.

## Criterio de aceptación
Un proyecto con 3 grupos de impresoras de modelos distintos (una repetida) se corta de una vez con el perfil de cada
grupo (cada cama igual que cortada sola con ese perfil), se guarda y se vuelve a abrir con sus grupos, y "Enviar
todo" manda cada cama a su impresora (probado contra el envío de prueba, sin impresora real).
