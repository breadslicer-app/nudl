---
title: Publicar la primera versión (instalador de Windows y APK) y estrenar el actualizador
milestone: M5 · nudl Remoto (servicio) y lanzamiento
labels: [lanzamiento, distribución]
depends: []
---
## Qué hacer
Solo falta el visto bueno del usuario. El actualizador de la app (`apps/gui/src/update.rs`, PC y celular) ya mira
las versiones de `breadslicer-app/nudl` en GitHub; hasta que haya una, no ofrece nada.

1. Poner la versión en `Cargo.toml` (`[workspace.package] version`, `X.Y.Z`; una de desarrollo es `X.Y.Z-dev.N` y
   solo la ven las copias de desarrollo), hacer commit y push de `main`.
2. `scripts/release.sh`: arma `nudl-X.Y.Z-windows-x64-setup.exe` (Inno Setup 6) y
   `nudl-X.Y.Z-android-arm64.apk` (firmado con la clave de release, ver `scripts/build_android.sh`) y muestra sus SHA-256.
3. Probar el instalador una vez a mano (instalar, abrir un modelo, `nudl bridge status`, desinstalar).
4. `scripts/release.sh --publish` (o `gh release create vX.Y.Z <los dos archivos> --repo breadslicer-app/nudl`).
   GitHub guarda el SHA-256 de cada archivo (`digest`), que es lo que el actualizador compara.
5. En el celular del usuario: tiene instalado un APK firmado con la clave de depuración; el primero firmado con la
   clave de release no se instala encima. Desinstalar nudl una vez e instalar el APK de la versión (se pierden los
   ajustes guardados en el celular). Desde ahí, las versiones siguientes se actualizan solas desde la app.

## Cómo se ve que funciona
- Una copia anterior instalada con el instalador muestra "nudl X.Y.Z disponible · Actualizar" arriba a la derecha
  unos segundos después de abrirla; un clic descarga, otro pide confirmar, otro instala y cierra nudl.
- En el celular aparece la franja arriba de la vista 3D; la primera vez Android pide permitir "instalar apps de
  esta fuente".
