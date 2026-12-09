<div align="center">

# Vasak Gallery

[![Quality Gate Status](https://sonarcloud.io/api/project_badges/measure?project=Vasak-OS_vasak-gallery&metric=alert_status)](https://sonarcloud.io/summary/new_code?id=Vasak-OS_vasak-gallery)
[![Lines of Code](https://sonarcloud.io/api/project_badges/measure?project=Vasak-OS_vasak-gallery&metric=ncloc)](https://sonarcloud.io/summary/new_code?id=Vasak-OS_vasak-gallery)
[![Bugs](https://sonarcloud.io/api/project_badges/measure?project=Vasak-OS_vasak-gallery&metric=bugs)](https://sonarcloud.io/summary/new_code?id=Vasak-OS_vasak-gallery)
[![Maintainability Rating](https://sonarcloud.io/api/project_badges/measure?project=Vasak-OS_vasak-gallery&metric=sqale_rating)](https://sonarcloud.io/summary/new_code?id=Vasak-OS_vasak-gallery)
[![Security Rating](https://sonarcloud.io/api/project_badges/measure?project=Vasak-OS_vasak-gallery&metric=security_rating)](https://sonarcloud.io/summary/new_code?id=Vasak-OS_vasak-gallery)
[![Reliability Rating](https://sonarcloud.io/api/project_badges/measure?project=Vasak-OS_vasak-gallery&metric=reliability_rating)](https://sonarcloud.io/summary/new_code?id=Vasak-OS_vasak-gallery)

Aplicación de galería de fotos y videos para el escritorio VasakOS.

![VasakOS](https://img.shields.io/badge/VasakOS-Desktop-6A0DAD?style=flat-square)
![Platform](https://img.shields.io/badge/platform-Linux-1793D1?style=flat-square&logo=linux&logoColor=white)
![License](https://img.shields.io/badge/license-GPL--3.0-4CAF50?style=flat-square)
![Release](https://img.shields.io/github/v/release/Vasak-OS/vasak-gallery?style=flat-square&color=4CAF50)

</div>

## Resumen

Vasak Gallery es una aplicación de escritorio hecha con Tauri 2 y Vue 3 para ver y organizar fotos y videos en VasakOS.

Lo que hace hoy, según el código:

- Escanea las carpetas de imágenes, descargas y videos del usuario (`~/Pictures`, `~/Downloads` y `~/Videos`/`Vídeos`/`Vidéos` cuando existen) y agrega a la galería los archivos de imagen y video que todavía no están indexados.
- Genera miniaturas: imágenes con `image` (JPEG, 200 px de lado máximo) y videos con `ffmpeg` (un cuadro a los 500 ms).
- Guarda el índice en SQLite en `~/.cache/vasak-gallery/gallery.db` y las miniaturas en `~/.cache/vasak-gallery/thumbnails/`.
- Muestra la biblioteca en una grilla agrupada por mes, con barra lateral de línea de tiempo y conteo de elementos.
- Permite filtrar por todo/imágenes/videos, ordenar por más recientes o más antiguos, y reescanear.
- Abre fotos y videos en un visor a pantalla completa (lightbox): zoom y arrastre en imágenes, reproducción de video con controles de posición y volumen.
- Menú contextual (vía `tauri-plugin-vsk-contextual-menu`): abrir, abrir con la aplicación del sistema, copiar imagen (solo imágenes), copiar ruta, mostrar en el gestor de archivos y definir como fondo de escritorio (solo imágenes). Copiar imagen/texto usa el portapapeles GTK desde el backend.
- Carga traducciones desde `src-tauri/locales` (español e inglés) y toma el idioma inicial de `LC_ALL`/`LC_MESSAGES`/`LANG`.
- Usa los plugins de VasakOS para configuración, iconos, i18n, menú contextual y diario del sistema (`vsk-journal`).

## Instalación

### Desde el PKGBUILD (Arch Linux)

La receta está en `Vasak-OS/PKGBUILDS` (`vasak-gallery-git/PKGBUILD`):

```bash
git clone https://github.com/Vasak-OS/PKGBUILDS.git
cd PKGBUILDS/vasak-gallery-git
makepkg -si
```

Dependencias declaradas en la receta: `cairo`, `desktop-file-utils`, `gdk-pixbuf2`, `glib2`, `gtk3`, `hicolor-icon-theme`, `libsoup3`, `webkit2gtk-4.1`, `dbus`, `gst-libav`, `gst-plugins-bad`, `gst-plugins-base`, `gst-plugins-good`, `gst-plugins-ugly`, `sqlite`, `ffmpeg`, `xdg-utils`.

## Desarrollo

### Requisitos

- [Rust](https://rustup.rs/) (stable)
- [Bun](https://bun.sh/)
- Dependencias del sistema para compilar Tauri/WebKitGTK en Linux (las mismas que usa el CI): `libwebkit2gtk-4.1-dev`, `libsqlite3-dev`, `lld`, `build-essential`.

### Comandos

```bash
# Instalar dependencias JS
bun install --frozen-lockfile

# Desarrollo (frontend + Tauri)
bun run dev

# Compilar frontend (vue-tsc + vite)
bun run build

# Vista previa del frontend
bun run preview

# Pruebas JS
bun test

# Lint (Biome)
bun run lint
bun run lint:fix
bun run format

# Tauri CLI
bun run tauri -- <comando>
```

## Estructura

```text
vasak-gallery/
├── src/                        # Frontend Vue 3
│   ├── assets/                 # Estilos globales
│   ├── components/             # Grilla, lightbox, barra de tiempo, tarjetas
│   ├── composables/            # Menú contextual, acciones, notificaciones, meses
│   ├── layouts/                # Layout de ventana
│   ├── router/                 # Rutas (hash router)
│   ├── tools/                  # Utilidades (saneado de URLs para CSP)
│   ├── types/                  # Tipos de la galería
│   └── views/                  # Vista principal
├── src-tauri/                  # Backend Tauri (crate `vasak-gallery`)
│   ├── src/
│   │   ├── indexer/            # Escaneo, base SQLite, miniaturas y comandos
│   │   ├── clipboard.rs        # Copiar imagen/texto al portapapeles (GTK)
│   │   ├── lib.rs              # Arranque de la app y registro de plugins/comandos
│   │   └── main.rs             # Entrada binaria
│   ├── locales/                # Traducciones (en.yml, es.yml)
│   ├── icons/                  # Íconos de la app
│   ├── capabilities/           # Capacidades Tauri
│   └── tauri.conf.json         # Configuración de Tauri/bundle
├── tests/                      # Pruebas JS (bun test)
└── .github/workflows/ci.yml    # CI compartido de VasakOS
```

## Pruebas y calidad

```bash
# Pruebas JS (como en CI)
bun test

# Lint
bunx --bun biome check .

# Tipos
bunx vue-tsc --noEmit

# Pruebas Rust (las que corre el CI)
cd src-tauri && cargo fmt --check
cd src-tauri && cargo test -p vasak-gallery --locked
```

El CI (`.github/workflows/ci.yml`) usa el workflow compartido `Vasak-OS/.github/.github/workflows/app.yml` y ejecuta pruebas Rust con `pruebas_rust: -p vasak-gallery`.

## Configuración

La aplicación no define un archivo de configuración propio. El idioma se toma del entorno (`LC_ALL`, `LC_MESSAGES`, `LANG`; si no hay uno válido, usa español) y la acción «definir como fondo de escritorio» escribe el fondo en la configuración del sistema mediante `tauri-plugin-config-manager`.

## Contribuir

- [Guía de contribución](https://github.com/Vasak-OS/.github/blob/main/CONTRIBUTING.md)
- [Plantillas de issues](https://github.com/Vasak-OS/.github/tree/main/.github/ISSUE_TEMPLATE)
- [Seguridad](https://github.com/Vasak-OS/.github/blob/main/SECURITY.md)
- [Avisos](https://github.com/Vasak-OS/.github/blob/main/AVISOS.md)
- Reglas del taller: [AGENTS.md](https://github.com/Vasak-OS/workspace/blob/main/AGENTS.md)

## Contribuidores

> Este bloque lo actualiza el CI; muestra quienes aportaron código a este repo.

<div align="center">
  <a href="https://github.com/JoaquinDecima" target="_blank"><img src="https://avatars.githubusercontent.com/u/11674229?v=4&s=40" width="40" height="40" alt="JoaquinDecima" style="border-radius: 50%; margin: 2px;" title="JoaquinDecima (147 contribuciones)"></a><a href="https://github.com/dependabot[bot]" target="_blank"><img src="https://avatars.githubusercontent.com/in/29110?v=4&s=40" width="40" height="40" alt="dependabot[bot]" style="border-radius: 50%; margin: 2px;" title="dependabot[bot] (2 contribuciones)"></a>
</div>

[Ver todos los contribuidores](https://github.com/Vasak-OS/vasak-gallery/graphs/contributors)

## Donadores

<div align="center">
  <a href="https://github.com/sponsors/JoaquinDecima/sponsorships?tier_id=402280&preview=false" target="_blank">
    <img src="https://img.shields.io/badge/Sponsor-$1-ff69b4?style=for-the-badge&logo=github-sponsors&logoColor=white" alt="Sponsor $1" />
  </a>
  <a href="https://github.com/sponsors/JoaquinDecima/sponsorships?tier_id=402281&preview=false" target="_blank">
    <img src="https://img.shields.io/badge/Sponsor-$2-blue?style=for-the-badge&logo=github-sponsors&logoColor=white" alt="Sponsor $2" />
  </a>
  <a href="https://github.com/sponsors/JoaquinDecima/sponsorships?tier_id=402282&preview=false" target="_blank">
    <img src="https://img.shields.io/badge/Sponsor-$5-green?style=for-the-badge&logo=github-sponsors&logoColor=white" alt="Sponsor $5" />
  </a>
  <a href="https://github.com/sponsors/JoaquinDecima/sponsorships?tier_id=402283&preview=false" target="_blank">
    <img src="https://img.shields.io/badge/Sponsor-$10-orange?style=for-the-badge&logo=github-sponsors&logoColor=white" alt="Sponsor $10" />
  </a>
</div>

---

<div align="center">

Hecho con 💜 para VasakOS

</div>
