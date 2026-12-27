# SPDX-License-Identifier: GPL-3.0-only
# Joelive: pinta una página web fuera de pantalla (WebKitGTK) y deja cada
# fotograma, en RGBA, en un archivo compartido. Por la salida estándar avisa de
# que ya lo tiene abierto («O») y de cada fotograma («F») y por la entrada espera a que Joelive lo recoja («A»)
# antes de escribir otro. Si la entrada se cierra, termina.
import os
import sys
import time

try:
    import gi

    gi.require_version("Gdk", "3.0")
    gi.require_version("Gtk", "3.0")
    gi.require_version("WebKit2", "4.1")
    from gi.repository import Gdk, GLib, Gtk, WebKit2
except Exception as error:  # falta python3-gi o gir1.2-webkit2-4.1
    sys.stderr.write("joelive-web: %s\n" % error)
    sys.exit(3)

url, width, height, fps, frame_path, css = sys.argv[1:7]
width, height, fps = int(width), int(height), max(1, int(fps))
GLib.set_prgname("joelive-web")

window = Gtk.OffscreenWindow()
window.set_default_size(width, height)
visual = window.get_screen().get_rgba_visual()
if visual:
    window.set_visual(visual)
window.set_app_paintable(True)

content = WebKit2.UserContentManager()
if css:
    content.add_style_sheet(
        WebKit2.UserStyleSheet(css, WebKit2.UserContentInjectedFrames.ALL_FRAMES, WebKit2.UserStyleLevel.USER, None, None)
    )
# Las alertas suenan solas, sin que nadie pulse nada.
policies = WebKit2.WebsitePolicies(autoplay=WebKit2.AutoplayPolicy.ALLOW)
view = WebKit2.WebView(user_content_manager=content, website_policies=policies)
view.set_background_color(Gdk.RGBA(0, 0, 0, 0))
view.set_size_request(width, height)
# Fuera de pantalla no hay contexto de OpenGL: la página se pinta por software.
view.get_settings().set_hardware_acceleration_policy(WebKit2.HardwareAccelerationPolicy.NEVER)
# WebKit no deja arrancar el audio ni el vídeo de una página que no está en una
# ventana de verdad, y una fuera de pantalla no le cuenta. Se le presenta
# primero una ventana normal, que nunca se muestra, y se le oculta la mudanza.
anchor = Gtk.Window()
anchor.add(view)
anchor.realize()
hidden_move = view.connect("hierarchy-changed", lambda w, _old: w.stop_emission_by_name("hierarchy-changed"))
anchor.remove(view)
window.add(view)
view.disconnect(hidden_move)
window.show_all()

frame_file = os.open(frame_path, os.O_WRONLY)
# Ya abierto: Joelive puede borrar el nombre y no queda nada si alguno muere.
sys.stdout.write("O\n")
sys.stdout.flush()
state = {"moving": 0.0, "waiting": False, "next": 0.0, "last": 0.0}


def damaged(*_):
    # Los avisos no llegan uno por repintado: con uno, se da por viva un rato.
    state["moving"] = time.monotonic() + 0.25
    return False


def tick():
    now = time.monotonic()
    if state["waiting"] or now < state["next"]:
        return True
    # Con la página quieta no se copia nada, salvo una vez por segundo por si acaso.
    if now > state["moving"] and now - state["last"] < 1.0:
        return True
    pixels = window.get_pixbuf()
    if pixels is None or pixels.get_width() != width or pixels.get_height() != height:
        return True
    if not pixels.get_has_alpha() or pixels.get_rowstride() != width * 4:
        return True
    state["waiting"], state["last"] = True, now
    # A ritmo fijo; si se retrasa, no intenta recuperar lo perdido.
    state["next"] = max(state["next"] + 1.0 / fps, now)
    os.pwrite(frame_file, pixels.get_pixels(), 0)
    try:
        sys.stdout.write("F\n")
        sys.stdout.flush()
    except OSError:
        Gtk.main_quit()
        return False
    return True


def from_joelive(channel, condition):
    if condition & (GLib.IO_HUP | GLib.IO_ERR):
        Gtk.main_quit()
        return False
    data = os.read(0, 256)
    if not data:
        Gtk.main_quit()
        return False
    if b"R" in data:
        view.reload_bypass_cache()
    if b"A" in data:
        state["waiting"] = False
    return True


def crashed(*_):
    # El proceso de la página murió: se vuelve a cargar.
    GLib.timeout_add_seconds(2, lambda: view.reload() and False)


window.connect("damage-event", damaged)
view.connect("web-process-terminated", crashed)
GLib.io_add_watch(0, GLib.IO_IN | GLib.IO_HUP | GLib.IO_ERR, from_joelive)
# El reloj va más fino que los fps: el ritmo lo marca `next`, no el temporizador.
GLib.timeout_add(4, tick)
view.load_uri(url)
Gtk.main()
