# Especificación de Diseño UI/UX y Sistema Visual
**Proyecto:** Celari  
**Versión:** 1.1  
**Objetivo estético:** Moderno, limpio, de baja fatiga visual y fiel a la ergonomía rápida del editor clásico de Flash.

---

## 1. Filosofía Visual: "El Escenario es el Protagonista"

Muchos editores creativos modernos sufren de *ruido visual*: decenas de botones con colores chillones, bordes gruesos y paneles abiertos simultáneamente que compiten con la obra del artista. Para evitar sobrecargar la vista durante sesiones largas de animación, la interfaz de **Celari** se rige por cuatro reglas estrictas:

1. **Cromática neutra sin negro puro:** El modo oscuro predeterminado ("Grafito Suave") usa grises profundos ligeramente fríos (`#13151A` a `#232730`) en lugar de `#000000`, reduciendo el efecto de halación al leer texto claro y suavizando el contraste respecto al escenario iluminado.
2. **Un solo color de acento cálido:** Un ámbar/cobre suave (`#E5904D`) reservado exclusivamente para indicar el foco activo (herramienta seleccionada, cabezal de reproducción y botón primario de exportación).
3. **Separación por elevación y líneas de 1 px:** En lugar de recuadros pesados, los paneles se separan mediante sutiles saltos de luminancia y divisores translúcidos (`rgba(255,255,255,0.06)`).
4. **Revelación progresiva (*Progressive Disclosure*):** El inspector derecho nunca muestra todas las opciones del programa a la vez; únicamente presenta las propiedades relevantes a la herramienta, capa o fotograma seleccionado actualmente.

---

## 2. Tokens de Diseño (Listos para `egui::Visuals`)

El equipo de ingeniería en Rust implementará estos valores exactos dentro de `celari-app/src/theme.rs`:

| Token Semántico | Modo Grafito Suave (Default) | Modo Claro Neutro | Uso Principal |
| :--- | :--- | :--- | :--- |
| `bg_canvas` | `#13151A` | `#E6E8EC` | Fondo exterior del escenario (*Pasteboard*) |
| `bg_panel` | `#1B1E25` | `#F5F6F8` | Barra superior, herramientas, inspector y *timeline* |
| `bg_elevated` | `#232730` | `#FFFFFF` | Tarjetas de propiedades, selectores y botones secundarios |
| `bg_hover` | `#2B303B` | `#EBEEF2` | Estado *hover* de botones e ítems de lista |
| `text_primary` | `#E7E9EE` | `#181B22` | Etiquetas activas, nombres de capa y valores numéricos |
| `text_secondary` | `#9CA3B2` | `#525866` | Etiquetas descriptivas y controles inactivos |
| `text_muted` | `#666E7F` | `#8B92A2` | Títulos de sección, atajos de teclado y números de regla |
| `border_subtle` | `rgba(255,255,255,0.06)` | `rgba(24,27,34,0.08)` | Divisores entre paneles y celdas del *timeline* |
| `accent` | `#E5904D` | `#D97736` | Herramienta activa, cabezal (*playhead*) y CTA Exportar |
| `tween_band` | `rgba(129,140,248,0.16)` | `rgba(99,102,241,0.16)` | Fondo de tramos con *Classic Tween* en la línea de tiempo |
| `audio_wave` | `#4DB6AC` | `#0D9488` | Forma de onda vectorial en capas de audio |
| `onion_prev` | `#E05A6D` (14%–26%) | `#E05A6D` (14%–26%) | Fantasmas de fotogramas anteriores (*Onion Skin*) |
| `onion_next` | `#34B38A` (12%–24%) | `#34B38A` (12%–24%) | Fantasmas de fotogramas posteriores (*Onion Skin*) |

### Tipografía y Espaciado
* **Fuente de interfaz:** `Inter` (`13 px` base, `11 px` etiquetas secundarias y títulos de sección en mayúsculas con `tracking: +0.06em`).
* **Fuente monoespaciada:** `JetBrains Mono` (`11–12 px`) exclusivamente para contadores de fotogramas, segundos, porcentajes de zoom y dimensiones del escenario (evita saltos visuales al reproducir).
* **Sistema de rejilla:** Múltiplos de `4 px`. Radios de borde: `6 px` en botones pequeños, `8–12 px` en tarjetas agrupadas y `16 px` en modales.

---

## 3. Distribución del Espacio de Trabajo (*Layout*)

```text
+-------------------------------------------------------------------------+
| [Celari] Proyecto / Escena 1    [ - 100% + | Cebolla | Enfoque ]  [Exp] |  44 px
+----+-------------------------------------------------------+------------+
|    |                                                       | [Prop|Bib] |
|  V |                                                       |            |
|  A |                 ESCENARIO (STAGE)                     | Trazo      |
|  Q |              (Lienzo 16:9 sobre fondo                 | Curva Ease |
| -- |                 pasteboard tranquilo)                 | Escenario  |
|  Y |                                                       |            |
|  B |                                                       |            |
|  O |                                                       |            |
|  R |                                                       |            |
|  K |                                                       |            |
|  E |                                                       |            |
+----+-------------------------------------------------------+------------+
| [<] [>] [Loop]  01 / 48 · 0.00s               [Clave F6] [Vacío F7] [+] |  40 px
+------------------+------------------------------------------------------+
| Capas      👁 🔒 | 1    5    10   15   20   25   30   35   40   45      |
| ● Trazos         | ●──────────●──────────●──────────●                   |  188 px
| ■ Personaje      | ●=========>●=========>●=========>●==========>●       |
| ● Fondo          | ●─────────────────────────────────────────────────── |
| ● Voz_Intro.wav  | ▁▂▅▇█▆▃▁▁▁▁▂▄▇█▅▃▁▁▁▁▁▁▂▅▆█▇▄▂▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁   |
+------------------+------------------------------------------------------+
```

### Reglas Ergonómicas Clave
* **Barra de herramientas izquierda fija de `52 px`:** Una única columna vertical sin textos (solo iconos finos de `1.8 px` de grosor de trazo + *tooltip* con atajo). Agrupada en dos bloques: *Selección/Transformación* y *Creación/Relleno*.
* **Inspector derecho unificado (`264 px`):** Fusiona *Propiedades* y *Biblioteca* mediante un selector segmentado superior, evitando abrir dos columnas laterales simultáneas que estrechen el escenario.
* **Modo Enfoque (`Tab`):** Oculta instantáneamente la barra izquierda y el inspector derecho dejando únicamente el escenario y la línea de tiempo para sesiones puras de dibujo cuadro a cuadro.
* **Línea de tiempo abajo (o acoplable arriba):** Por defecto abajo para seguir la ergonomía moderna de editores audiovisuales, con opción de preferencia en configuración para moverla arriba (estilo Flash MX clásico) mediante `egui_dock`.

---

## 4. Mapa de Atajos de Teclado (Compatibilidad Flash)

Para que cualquier animador con experiencia previa en Flash se sienta en casa desde el minuto uno:

| Acción | Atajo Principal | Contexto |
| :--- | :--- | :--- |
| Selección / Subselección / Transformación | `V` / `A` / `Q` | Global |
| Lápiz / Pincel / Línea / Pluma | `Y` / `B` / `N` / `P` | Global |
| Rectángulo / Óvalo / Bote de Pintura / Borrador | `R` / `O` / `K` / `E` | Global |
| Reproducir / Pausar en escenario | `Enter` o `Espacio` | Global |
| Fotograma anterior / siguiente (con *scrubbing*) | `,` / `.` | Global |
| Extender fotograma / Clave / Clave vacío | `F5` / `F6` / `F7` | Timeline |
| Convertir selección en Símbolo | `F8` | Escenario |
| Activar/desactivar Papel Cebolla (*Onion Skin*) | `Alt + O` | Global |
| Modo Enfoque (ocultar paneles laterales) | `Tab` | Global |
| Paneo temporal del lienzo | Mantener `Espacio` + arrastrar | Escenario |