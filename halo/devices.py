"""A window with every device the app sees: its name, its type and its level.

The tray keeps a single icon, so this window is the place to see all of them at
once. It opens from the tray icon itself (the icon's default action, which a left
click and therefore a double click both run) and keeps itself up to date while it
is open.

Like the menu (flyout.py) and "What's new", it lives in the one tkinter thread,
FlyoutHost; everything here runs in that thread.
"""
from __future__ import annotations

import logging
import threading
import time
from dataclasses import dataclass
from typing import Callable, List, Optional

from . import flyout, i18n

log = logging.getLogger("halo_battery")

WIDTH = 430               # px at 100 %
PAD = 16                  # around the window
CARD_PAD = 12             # inside a device's card
GAP = 6                   # between two cards
REFRESH_MS = 1500         # how often the window reads the devices again


@dataclass
class Row:
    """One device, as the window shows it."""
    name: str
    detail: str = ""       # its type, and charging / asleep when that is the case
    level: str = ""        # "76%", "约 55%（中等）", or "" when nothing is known
    current: bool = False  # its icon is the one in the tray
    low: bool = False      # at or below its alert level


def palette(light: bool) -> dict:
    """The window's colours, from the Windows app theme."""
    if light:
        return {"bg": "#f3f3f3", "card": "#ffffff", "border": "#e3e3e3",
                "text": "#000000", "muted": "#5f5f5f", "accent": "#0067c0",
                "low": "#c42b1c"}
    return {"bg": "#1f1f1f", "card": "#2b2b2b", "border": "#3a3a3a",
            "text": "#f2f2f2", "muted": "#a6a6a6", "accent": "#4cc2ff",
            "low": "#ff99a4"}


_window: Optional["DevicesWindow"] = None


def is_open() -> bool:
    """True while the window is on screen (the app polls faster then: it shows
    live numbers, not a reading from a minute ago)."""
    return _window is not None and _window.alive()


def show(host, rows: Callable[[], List[Row]],
         refresh: Optional[Callable[[], None]] = None) -> bool:
    """Open the window (from any thread), or bring it to the front when it is open.
    -> False when tkinter is not available."""
    def make() -> None:
        global _window
        if _window is not None and _window.alive():
            _window.update_rows(rows())
            _window.win.deiconify()
            _window.win.lift()
            _window.win.focus_force()
            return
        try:
            _window = DevicesWindow(host, rows, refresh)
        except Exception as e:
            log.exception("devices: %s", e)
            _window = None

    return host.call(make)


class DevicesWindow:
    def __init__(self, host, rows: Callable[[], List[Row]],
                 refresh: Optional[Callable[[], None]]):
        self.host = host
        self.rows_fn = rows
        self.refresh_fn = refresh
        tk = self.tk = host._tk
        root = self.root = host._root
        self.light = flyout.apps_use_light_theme()
        c = self.c = palette(self.light)
        try:
            scale = root.winfo_fpixels("1i") / 96.0
        except Exception:
            scale = 1.0
        self.scale = scale if scale > 0 else 1.0
        px = self.px = lambda v: max(1, round(v * self.scale))
        base = host._font.nametofont("TkDefaultFont")

        def font(size: int, bold: bool = False):
            f = base.copy()
            f.configure(size=-px(size), weight="bold" if bold else "normal", slant="roman")
            return f

        self.f_title = font(15, True)
        self.f_sub = font(9)
        self.f_name = font(11, True)
        self.f_detail = font(9)
        self.f_level = font(17, True)
        self.f_button = font(9)

        win = self.win = tk.Toplevel(root)
        win.title(i18n.tr("Wireless devices"))
        win.configure(bg=c["bg"])
        win.resizable(False, False)
        win.protocol("WM_DELETE_WINDOW", self.close)
        try:
            win.attributes("-topmost", False)
        except Exception:
            pass

        outer = tk.Frame(win, bg=c["bg"], padx=px(PAD), pady=px(PAD))
        outer.pack(fill="both", expand=True)
        tk.Label(outer, text=i18n.tr("Wireless devices"), font=self.f_title, bg=c["bg"],
                 fg=c["text"], anchor="w").pack(fill="x")
        self.sub = tk.Label(outer, text="", font=self.f_sub, bg=c["bg"], fg=c["muted"],
                            anchor="w")
        self.sub.pack(fill="x", pady=(px(2), px(10)))

        self.body = tk.Frame(outer, bg=c["bg"])
        self.body.pack(fill="x")
        self._cards: List[tuple] = []      # (name, detail, level, bar) per device
        self._names: List[str] = []

        foot = tk.Frame(outer, bg=c["bg"])
        foot.pack(fill="x", pady=(px(12), 0))
        self.updated = tk.Label(foot, text="", font=self.f_sub, bg=c["bg"], fg=c["muted"],
                                anchor="w")
        self.updated.pack(side="left")
        tk.Button(foot, text=i18n.tr("Refresh now"), font=self.f_button, command=self._refresh,
                  relief="flat", bd=0, padx=px(12), pady=px(4), bg=c["card"], fg=c["text"],
                  activebackground=c["border"], activeforeground=c["text"],
                  cursor="hand2").pack(side="right")

        self._job = None                      # the self-refresh timer
        self.update_rows(self.rows_fn())
        self._center()
        self._job = win.after(REFRESH_MS, self._tick)

    # ---------------- content
    def alive(self) -> bool:
        try:
            return bool(self.win.winfo_exists())
        except Exception:
            return False

    def update_rows(self, rows: List[Row]) -> None:
        c, px = self.c, self.px
        names = [r.name for r in rows]
        if names != self._names:                   # the devices themselves changed
            for child in self.body.winfo_children():
                child.destroy()
            self._cards = []
            if not rows:
                self.tk.Label(self.body, text=i18n.tr("No devices found"), font=self.f_detail,
                              bg=c["bg"], fg=c["muted"], anchor="w").pack(
                                  fill="x", pady=(0, px(GAP)))
            for r in rows:
                card = self.tk.Frame(self.body, bg=c["card"], highlightbackground=c["border"],
                                     highlightthickness=1, padx=px(CARD_PAD), pady=px(8))
                card.pack(fill="x", pady=(0, px(GAP)))
                # a thin bar marks the device whose icon is the one in the tray
                bar = self.tk.Frame(card, bg=c["accent"] if r.current else c["card"],
                                    width=px(3))
                bar.pack(side="left", fill="y", padx=(0, px(9)))
                text = self.tk.Frame(card, bg=c["card"])
                text.pack(side="left", fill="x", expand=True)
                name = self.tk.Label(text, text=r.name, font=self.f_name, bg=c["card"],
                                     fg=c["text"], anchor="w", justify="left")
                name.pack(fill="x")
                detail = self.tk.Label(text, text=r.detail, font=self.f_detail, bg=c["card"],
                                       fg=c["muted"], anchor="w", justify="left")
                detail.pack(fill="x")
                level = self.tk.Label(card, text="", font=self.f_level, bg=c["card"],
                                      fg=c["text"], anchor="e")
                level.pack(side="right", padx=(px(8), 0))
                self._cards.append((name, detail, level, bar))
            self._names = names
        for (name, detail, level, bar), r in zip(self._cards, rows):
            name.configure(text=r.name)
            detail.configure(text=r.detail)
            level.configure(text=r.level or "—", fg=c["low"] if r.low else c["text"])
            bar.configure(bg=c["accent"] if r.current else c["card"])
        self.sub.configure(text=i18n.format_tr("{n} devices", n=len(rows)))
        self.updated.configure(text=i18n.format_tr("Updated at {time}",
                                                   time=time.strftime("%H:%M:%S")))

    def _tick(self) -> None:
        try:
            self.update_rows(self.rows_fn())
        except Exception as e:                      # the window must outlive a bad poll
            log.warning("devices: %s", e)
        try:
            self._job = self.win.after(REFRESH_MS, self._tick)
        except Exception:
            self._job = None

    def _refresh(self) -> None:
        """The button: ask the app to read the devices now, without freezing the window."""
        if self.refresh_fn is None:
            self.update_rows(self.rows_fn())
            return
        threading.Thread(target=self.refresh_fn, daemon=True).start()

    def _center(self) -> None:
        w = self.win
        try:
            w.update_idletasks()
            width = max(self.px(WIDTH), w.winfo_reqwidth())
            height = w.winfo_reqheight()
            w32 = self.host._w
            if w32 is not None:
                cx, cy = w32.cursor()
                (left, top, right, bottom), _scale = w32.monitor(cx, cy)
            else:
                left, top = 0, 0
                right, bottom = w.root.winfo_screenwidth(), w.root.winfo_screenheight()
            x = left + max(0, (right - left - width) // 2)
            y = top + max(0, (bottom - top - height) // 3)
            w.geometry(f"{width}x{height}+{x}+{y}")
        except Exception as e:
            log.debug("devices: geometry: %s", e)

    def close(self) -> None:
        global _window
        if self._job is not None:
            try:
                self.win.after_cancel(self._job)
            except Exception:
                pass
            self._job = None
        try:
            self.win.destroy()
        except Exception:
            pass
        if _window is self:
            _window = None
