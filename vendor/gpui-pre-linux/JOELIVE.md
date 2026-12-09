# gpui-pre-linux 0.3.12 parcheado

Copia de `gpui-pre-linux` 0.3.12 (crates.io) con un cambio: **zoom de la interfaz en
Wayland**. La interfaz de Midulive está pensada para el Mac, donde cada punto ocupa más;
en una pantalla de Linux al 100 % se ve pequeña, y GPUI no tiene zoom propio.

Con zoom `z`, un píxel lógico de GPUI ocupa `z` píxeles de la superficie de Wayland:

- Lo que llega del compositor se divide por `z`: el tamaño de `configure` (toplevel y
  popup), la posición del puntero (`enter`, `motion`) y el desplazamiento continuo.
- Lo que se le manda se multiplica: geometría de la ventana, tamaño mínimo, destino del
  viewport, regiones de entrada y opaca, posición del menú de ventana y rectángulo del IME.
- La escala de dibujo es la fraccionaria del monitor por `z` (y `z` ya desde el primer
  frame): se ve más grande y nítido, no estirado.

Necesita `wp_fractional_scale_v1` y `wp_viewporter` (GNOME, KDE…); sin ellos el zoom
queda en 1. X11 no cambia.

La app fija el zoom con `gpui_linux::set_ui_zoom` antes de abrir ventanas (Ajustes →
Tamaño de la interfaz); `JOELIVE_UI_SCALE=1.25` lo fuerza. Archivos tocados:
`src/gpui_linux.rs`, `src/linux.rs`, `src/linux/wayland.rs`, `src/linux/wayland/zoom.rs`
(nuevo), `src/linux/wayland/window.rs` y `src/linux/wayland/client.rs`.
