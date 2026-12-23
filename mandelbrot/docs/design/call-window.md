# Keeping a call visible while using other apps

Issue [#3292](https://github.com/tuna-os/gtk-office-suite/issues/3292). Looked at on 2026-12-23:
mutter and GNOME Shell on their `gnome-51` branches, wayland-protocols, GTK 4.22, and tuna-desktop
at commit `22c13f4`.

## What the desktops offer

### Wayland and GTK

* No protocol that GNOME implements lets an app ask to stay above other windows. `xdg_toplevel`
  has no such request, and neither has mutter's private `gtk-shell`.
* GTK 4 has no API for it either. `GDK_TOPLEVEL_STATE_ABOVE` only reports a state.
* A request on `xdg_toplevel` was proposed and closed without merging
  ([wayland-protocols !369](https://gitlab.freedesktop.org/wayland/wayland-protocols/-/merge_requests/369)).
* `xdg-pip`, a surface role for picture-in-picture windows, is still an open proposal
  ([wayland-protocols !132](https://gitlab.freedesktop.org/wayland/wayland-protocols/-/merge_requests/132)).
  Its windows would be above all others, left out of docks and placed by the compositor. mutter 51
  does not build it.

### GNOME

* The window menu (right-click on a header bar) has **Always on Top** and **Always on Visible
  Workspace**. The person sets them; an app cannot.
* The same is available as the `toggle-above` and `toggle-on-all-workspaces` keybindings, which
  have no default key.

### tuna-desktop

* It has the same two window menu items and the same two keybindings.
* Its scrolling layout puts Always on Top windows on top of the stacking order, but the window
  stays a column of the strip and scrolls out of view with it. A layer that windows can float in is
  requested in [tuna-desktop#1668](https://github.com/tuna-os/tuna-desktop/issues/1668).
* `org.tuna.shell.strip window-rules` matches windows by app ID and title, but can only set a
  default column width.
* It does not implement `xdg-pip`.

## Decision

The small call window is an ordinary window that the person opens, and pins from the window menu if
they want to. That works today on both desktops, and needs nothing from tuna-desktop in its
floating layout.

* The window only views the `CallState` that the call view and the call bar also use, so moving the
  call never touches the membership or the media connection.
* It is not transient for the main window. A transient window is stacked with its parent and
  minimized with it, which is what the window is there to avoid.
* Closing it does not end the call. The microphone may still be on, so the main window comes up
  with the room and its call bar, and says that the call goes on. In the connection states that the
  call bar does not show (connecting, disconnected and failed), the call view opens instead, so the
  call always has a view.

## What tuna-desktop would need to add

Nothing for the window as it is. To pin it without the window menu, in order of usefulness:

1. **The floating layer** of tuna-desktop#1668, where an Always on Top window stays in view while
   the strip scrolls. Without it the small window does not do its job in the scrolling layout.
2. **Window rules for Always on Top and Always on Visible Workspace**, in every layout. The person
   stays in control, and it needs no new protocol: the window is matched by its app ID and
   `xdg_toplevel_tag`, which the compositor already receives. Matching the title does not work,
   because it is the name of the room. Mandelbrot would have to set the tag, for which GTK 4.22
   has no API.
3. **`xdg-pip`**, once it is merged in wayland-protocols. GTK would need to support it before
   Mandelbrot could use it, and it should keep falling back to the ordinary window on GNOME.

A private tuna-desktop protocol to ask for Always on Top is not worth adding: every app could then
cover the others, and it would only work on one desktop.
