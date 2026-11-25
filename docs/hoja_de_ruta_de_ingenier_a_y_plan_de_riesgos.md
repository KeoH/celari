# Hoja de Ruta de Ingeniería, Gestión de Riesgos y Plan de Pruebas
**Proyecto:** Celari  
**Versión:** 1.2  

---

## 1. Hoja de Ruta por Fases (Roadmap)

El desarrollo se planifica de forma incremental para validar cuanto antes los dos componentes de mayor riesgo técnico: la fluidez del lienzo vectorial y la sincronización exacta de audio y video.

### Fase 0: Fundación y *Spikes* Técnicos (Semanas 1 - 3)
*Objetivo: Validar el stack tecnológico y eliminar incógnitas de rendimiento antes de construir la UI completa.*
* [ ] Configurar el Cargo Workspace con los 7 crates base (`celari-*`) y CI multiplataforma (GitHub Actions para Windows, macOS y Linux).
* [ ] **Spike A (Gráficos):** Integrar `eframe` (`egui` + `wgpu`) con un viewport incrustado de `vello_gpu` dibujando 5.000 curvas Bézier animadas a 60 FPS.
* [ ] **Spike B (Audio):** Prototipo con `cpal` + `symphonia` que reproduzca una pista WAV/MP3 con un contador atómico y permita *scrubbing* de baja latencia.
* [ ] **Spike C (Exportación):** Renderizar 120 fotogramas sintéticos en memoria + mezcla PCM y validar ambas salidas: (1) paquete **Secuencia PNG (con alfa recto) + WAV 24-bit** en Rust puro (`png` + `hound`) y (2) `.mp4` (H.264/AAC) mediante tubería a FFmpeg, midiendo el desfase A/V.

### Fase 1: Lienzo Vectorial y Línea de Tiempo (Semanas 4 - 9)
*Objetivo: Poder crear animaciones cuadro a cuadro y guardar proyectos.*
* [ ] Implementar `celari-model` completo y el patrón de comandos (*Undo/Redo*).
* [ ] Herramientas de dibujo en modo *Object Drawing*: Lápiz con suavizado Bézier, Pincel, Rectángulo, Óvalo, Línea y Borrador.
* [ ] Herramienta de selección y deformación directa de curvas (curvar aristas arrastrando el ratón).
* [ ] Widget personalizado de Línea de Tiempo (*Timeline*): capas, *keyframes* (`F5`, `F6`, `F7`), arrastrar fotogramas y cabezal (*playhead*).
* [ ] *Onion Skinning* configurable (fotogramas previos y posteriores con opacidad decreciente).
* [ ] Guardado y apertura del formato `.clr` (con guardado atómico).

### Fase 2: Símbolos, Biblioteca e Interpolación (Semanas 10 - 15)
*Objetivo: Alcanzar el flujo de trabajo productivo clásico de Flash para episodios completos.*
* [ ] Panel de Biblioteca y conversión a Símbolo (`F8`).
* [ ] Instancias de símbolos con modos *Loop*, *Play Once* y *Single Frame* (selector visual para *lip-sync*).
* [ ] Edición *in-situ* de símbolos anidados con migas de pan (*breadcrumbs* de navegación).
* [ ] Interpolación Clásica (*Classic Tween*) con transformaciones descompuestas y editor visual de curvas de *easing*.
* [ ] Herramienta de Transformación Libre con punto de pivote editable.
* [ ] Soporte para Capas Máscara y Capas Guía.

### Fase 3: Audio Completo, *Merge Drawing* y Exportación (Semanas 16 - 22)
*Objetivo: Exportar capítulos terminados con voces, música y efectos, tanto en video cerrado como en paquetes sin pérdida para montaje externo.*
* [ ] Capas de audio en el *Timeline* con caché visual de formas de onda (*waveforms* multinivel según el zoom).
* [ ] Modos de sincronización *Stream* y *Event*, recorte de clips, volumen y *fade in/out*.
* [ ] *Audio Scrubbing* fluido al mover el ratón o avanzar con las teclas `,` y `.` (atajos clásicos de Flash).
* [ ] Motor de *Merge Drawing* (subdivisión planar de trazos/rellenos) y Bote de Pintura con cierre de huecos (*Gap Closing*).
* [ ] Diálogo de Exportación con barra de progreso en segundo plano y cancelación soportando dos flujos principales:
  * **Paquete para Montaje Externo (Rust puro):** Secuencia de imágenes PNG sin pérdida (escalable a 1080p/4K/factor libre, con opción de canal alfa transparente) + pista de audio maestra **WAV PCM (48 kHz, 24-bit/32-bit float)** + manifiesto de metadatos.
  * **Video Cerrado (FFmpeg):** **MP4 (H.264 + AAC)** y **WebM (VP9 + Opus)**.

### Fase 4: Pulido, Composición Avanzada, Tabletas y Lanzamiento v1.0 (Semanas 23 - 26)
*Objetivo: Estabilidad de producción, integración avanzada con software de montaje y experiencia de usuario refinada.*
* [ ] Integración de presión e inclinación de tabletas gráficas (Windows Ink, macOS, Linux).
* [ ] Exportación avanzada por capas de video (secuencias PNG separadas) y *stems* de audio en WAV, además de fotograma suelto SVG/PNG y GIF animado.
* [ ] Múltiples escenas por proyecto y sistema de autoguardado/recuperación tras fallos.
* [ ] Optimización de memoria y rendimiento en proyectos de >5 minutos (caché de texturas para capas estáticas).
* [ ] Empaquetado nativo: instalador MSI/EXE (Windows), `.dmg` firmado (macOS), AppImage/Flatpak (Linux).

---

## 2. Matriz de Riesgos Técnicos y Mitigación

| Riesgo | Probabilidad | Impacto | Estrategia de Mitigación |
| :--- | :--- | :--- | :--- |
| **Inestabilidad numérica en *Merge Drawing* (auto-intersecciones Bézier)** | Alta | Alto | Separar estrictamente *Object Drawing* (Fase 1) de *Merge Drawing* (Fase 3). Usar tolerancias consistentes, apoyarse en `flo_curves`/`linesweeper` y blindar el módulo con *fuzzing* y *property-based testing*. |
| **Problemas de licencias o empaquetado de FFmpeg (H.264/GPL)** | Media | Alto | Utilizar FFmpeg como binario externo (*sidecar*) compilado bajo LGPL (usando `openh264` o codificadores del sistema operativo como MediaFoundation/VideoToolbox) o permitir descarga guiada. Adicionalmente, la exportación de **Secuencia PNG + WAV** funciona 100% en Rust puro sin depender de FFmpeg. |
| **Desincronización Audio/Video en exportaciones largas** | Media | Alto | Evitar acumular incrementos flotantes (`t += 1.0/fps`). Calcular siempre las marcas de tiempo desde índices enteros de fotograma y el mezclador de audio a partir de conteo exacto de muestras PCM. |
| **Incompatibilidad de GPU con *compute shaders* de `vello_gpu`** | Media | Medio | Incluir `vello_cpu` como motor de respaldo automático cuando `wgpu` no detecte un adaptador compatible o falle la inicialización de *compute shaders*. |
| **Latencia o saltos en el hilo de audio (*underruns*)** | Baja | Alto | Prohibir estrictamente `malloc`, `Mutex::lock` e I/O en el callback de `cpal`. Comunicar comandos desde la UI solo por canales *lock-free* (`rtrb`) y decodificar los clips en memoria RAM o en un hilo lector dedicado. |

---

## 3. Estrategia de Pruebas y Aseguramiento de Calidad (QA)

### 3.1 Pruebas Unitarias y Basadas en Propiedades (*Property-Based Testing*)
* **`celari-vector`:** Uso del crate `proptest` para generar miles de combinaciones aleatorias de curvas Bézier, validando que las operaciones de corte, suavizado y relleno nunca entren en pánico (`panic!`) ni produzcan coordenadas `NaN`/`Inf`.
* **`celari-timeline`:** Pruebas exhaustivas de anidamiento de símbolos (incluyendo detección de ciclos infinitos si un símbolo intenta contenerse a sí mismo) y continuidad matemática de *tweens*.

### 3.2 Pruebas de Regresión Visual (*Golden Image Tests*)
* Mantener una batería de proyectos `.clr` de referencia que cubran gradientes, máscaras, *onion skin*, símbolos anidados y *tweens*.
* En el pipeline de CI, renderizar fotogramas clave usando el backend determinista en CPU (`vello_cpu`) y compararlos píxel a píxel (con umbral perceptual SSIM/PSNR) contra imágenes de referencia aprobadas.

### 3.3 Pruebas Deterministas de Audio y Exportación
* **Test de impulso A/V (Claqueta digital):** Proyecto de prueba que dibuja un destello blanco exacto en los fotogramas $0, 24, 48, 2400$ acompañado de un pulso sinusoidal de $1\text{ kHz}$ en esos mismos fotogramas.
  * **Validación de Video (MP4/WebM):** Un script automatizado decodifica el video resultante y verifica que el destello visual y el pico de audio coincidan dentro de un margen $< 5\text{ ms}$.
  * **Validación de Montaje Externo (PNG + WAV):** Verifica que el número de archivos PNG generados sea exactamente $N$, que el canal alfa esté correctamente des-premultiplicado (sin halos oscuros en bordes semitransparentes) y que el archivo WAV contenga exactamente $S_{\text{total}} = s_{\text{start}}(N)$ muestras con los picos en los índices exactos.
* **Auditoría de tiempo real:** Uso de herramientas de verificación en pruebas de integración para confirmar cero asignaciones en el hilo de mezcla de audio.

---

## 4. Primeros Pasos Inmediatos para el Equipo

1. **Arquitecto / Tech Lead:** Crear el repositorio base con la estructura de Cargo Workspace (`celari-*`) y aprobar los *Spikes* de la Fase 0.
2. **Ingeniero de Gráficos:** Implementar la integración `egui` + `vello_gpu` y definir la API de `celari-render`.
3. **Ingeniero de Audio/Multimedia:** Implementar el decodificador `symphonia` + reloj maestro en `cpal` y validar tanto el exportador Rust puro (PNG + WAV) como el *pipe* a FFmpeg.
4. **Diseño UX/UI:** Definir el mapa de atajos de teclado (manteniendo compatibilidad por defecto con los atajos históricos de Flash: `V`, `A`, `B`, `Y`, `K`, `Q`, `F5`-`F8`, `,`, `.`) y los *wireframes* del espacio de trabajo.