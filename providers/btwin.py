"""Bluetooth devices and their battery, read straight from SetupAPI.

This is the same data bluetooth.py gets through PowerShell, from the same
properties:

  battery  DEVPKEY_Bluetooth_Battery     {104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2
  link     DEVPKEY_Bluetooth_IsConnected {83DA6326-97A6-4088-9453-A1923F573B29} 15
  name     DEVPKEY_Device_FriendlyName   {A45C254E-DF1C-4EFD-8020-67D146A850E0} 14

Only the way in differs. Get-PnpDevice and Get-PnpDeviceProperty run over
CIM/WMI and cost about 1.5 s and 1.4 s per call *whatever* they return - one
snapshot was ~3.5 s, so a level could not be refreshed more than once a
minute. SetupDiGetClassDevsW and SetupDiGetDevicePropertyW are the API those
cmdlets wrap; the same snapshot takes about 4 ms here.

Windows Settings reads the same DEVPKEY_Bluetooth_Battery, so the level shown
here is the level Settings shows - read straight from the source, not more
"native" and not less.

Windows only. snapshot() returns None on anything unexpected, and the caller
keeps using the PowerShell route.
"""
from __future__ import annotations

import re
import sys
from typing import Dict, List, Optional

# --- Win32 -------------------------------------------------------------------
DIGCF_PRESENT = 0x02
DIGCF_ALLCLASSES = 0x04          # DEVICEGUID needed without a class GUID

DEVPROP_TYPE_SBYTE = 0x00000002
DEVPROP_TYPE_BYTE = 0x00000003
DEVPROP_TYPE_INT16 = 0x00000004
DEVPROP_TYPE_UINT16 = 0x00000005
DEVPROP_TYPE_INT32 = 0x00000006
DEVPROP_TYPE_UINT32 = 0x00000007
DEVPROP_TYPE_INT64 = 0x00000008
DEVPROP_TYPE_UINT64 = 0x00000009
DEVPROP_TYPE_BOOLEAN = 0x00000011
DEVPROP_TYPE_STRING = 0x00000012

# type -> (width in bytes, signed)
_NUMBERS = {
    DEVPROP_TYPE_SBYTE: (1, True), DEVPROP_TYPE_BYTE: (1, False),
    DEVPROP_TYPE_INT16: (2, True), DEVPROP_TYPE_UINT16: (2, False),
    DEVPROP_TYPE_INT32: (4, True), DEVPROP_TYPE_UINT32: (4, False),
    DEVPROP_TYPE_INT64: (8, True), DEVPROP_TYPE_UINT64: (8, False),
    DEVPROP_TYPE_BOOLEAN: (1, False),
}

_ENUMERATORS = ("BTHENUM", "BTHLE")

_ok = False
try:
    import ctypes
    from ctypes import wintypes

    _setupapi = ctypes.WinDLL("setupapi", use_last_error=True)

    class _GUID(ctypes.Structure):
        _fields_ = [("Data1", wintypes.DWORD), ("Data2", wintypes.WORD),
                    ("Data3", wintypes.WORD), ("Data4", ctypes.c_ubyte * 8)]

    class _DEVPROPKEY(ctypes.Structure):
        _fields_ = [("fmtid", _GUID), ("pid", wintypes.DWORD)]

    class _SP_DEVINFO_DATA(ctypes.Structure):
        _fields_ = [("cbSize", wintypes.DWORD), ("ClassGuid", _GUID),
                    ("DevInst", wintypes.DWORD), ("Reserved", ctypes.c_void_p)]

    def _guid(text: str) -> "_GUID":
        parts = text.strip("{}").split("-")
        g = _GUID()
        g.Data1 = int(parts[0], 16)
        g.Data2 = int(parts[1], 16)
        g.Data3 = int(parts[2], 16)
        rest = parts[3] + parts[4]          # 4 + 12 hex digits = the 8 bytes of Data4
        for i in range(8):
            g.Data4[i] = int(rest[i * 2:i * 2 + 2], 16)
        return g

    KEY_BATTERY = _DEVPROPKEY(_guid("104EA319-6EE2-4701-BD47-8DDBF425BBE5"), 2)
    KEY_CONNECTED = _DEVPROPKEY(_guid("83DA6326-97A6-4088-9453-A1923F573B29"), 15)
    KEY_NAME = _DEVPROPKEY(_guid("A45C254E-DF1C-4EFD-8020-67D146A850E0"), 14)

    _setupapi.SetupDiGetClassDevsW.restype = wintypes.HANDLE
    _setupapi.SetupDiGetClassDevsW.argtypes = [
        ctypes.c_void_p, wintypes.LPCWSTR, wintypes.HWND, wintypes.DWORD]
    _setupapi.SetupDiEnumDeviceInfo.argtypes = [
        wintypes.HANDLE, wintypes.DWORD, ctypes.POINTER(_SP_DEVINFO_DATA)]
    _setupapi.SetupDiDestroyDeviceInfoList.argtypes = [wintypes.HANDLE]
    _setupapi.SetupDiGetDeviceInstanceIdW.argtypes = [
        wintypes.HANDLE, ctypes.POINTER(_SP_DEVINFO_DATA), wintypes.LPWSTR,
        wintypes.DWORD, ctypes.POINTER(wintypes.DWORD)]
    _setupapi.SetupDiGetDevicePropertyW.argtypes = [
        wintypes.HANDLE, ctypes.POINTER(_SP_DEVINFO_DATA), ctypes.POINTER(_DEVPROPKEY),
        ctypes.POINTER(wintypes.ULONG), ctypes.c_void_p, wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD), wintypes.DWORD]

    _ok = sys.platform == "win32"
except Exception:                                   # not Windows, or no setupapi
    _ok = False


def available() -> bool:
    """True when the native route can be used here."""
    return _ok


_HEX12 = re.compile(r"(?<![0-9A-F])([0-9A-F]{12})(?![0-9A-F])")
_ROOT = re.compile(r"^(BTHENUM|BTHLE)\\DEV_[0-9A-F]{12}")

# audio profiles: their presence is how a headset is told from, say, a mouse
AUDIO_SERVICES = ("0000110b-", "0000111e-", "00001108-", "00001131-")


def mac_of(instance_id: str) -> Optional[str]:
    """The device's MAC from any of its node ids: the root node names it
    (DEV_<MAC>), the service nodes carry it at the end (...&0&<MAC>_C00000000)."""
    s = (instance_id or "").upper()
    m = re.search(r"DEV_([0-9A-F]{12})(?![0-9A-F])", s)
    if m:
        return m.group(1)
    found = _HEX12.findall(s)
    return found[-1] if found else None


def _property(h, data, key) -> Optional[object]:
    """One device property, or None when the device does not have it."""
    buf = (ctypes.c_ubyte * 64)()
    ptype = wintypes.ULONG()
    need = wintypes.DWORD()
    ok = _setupapi.SetupDiGetDevicePropertyW(
        h, ctypes.byref(data), ctypes.byref(key), ctypes.byref(ptype),
        buf, ctypes.sizeof(buf), ctypes.byref(need), 0)
    if not ok:
        return None
    t = ptype.value
    raw = bytes(buf[:need.value or ctypes.sizeof(buf)])
    if t == DEVPROP_TYPE_STRING:
        try:
            return raw.decode("utf-16-le").split("\x00", 1)[0]
        except Exception:
            return None
    width = _NUMBERS.get(t)
    if width is None or len(raw) < width[0]:
        return None
    return int.from_bytes(raw[:width[0]], "little", signed=width[1])


def _nodes(enumerator: str) -> List[Dict[str, object]]:
    """Every present node of one enumerator, with what we need from it."""
    h = _setupapi.SetupDiGetClassDevsW(None, enumerator, None,
                                       DIGCF_PRESENT | DIGCF_ALLCLASSES)
    if not h or h == wintypes.HANDLE(-1).value:
        return []
    out: List[Dict[str, object]] = []
    try:
        index = 0
        while True:
            data = _SP_DEVINFO_DATA()
            data.cbSize = ctypes.sizeof(_SP_DEVINFO_DATA)
            if not _setupapi.SetupDiEnumDeviceInfo(h, index, ctypes.byref(data)):
                break
            index += 1
            buf = ctypes.create_unicode_buffer(1024)
            need = wintypes.DWORD()
            if not _setupapi.SetupDiGetDeviceInstanceIdW(
                    h, ctypes.byref(data), buf, ctypes.sizeof(buf), ctypes.byref(need)):
                continue
            instance_id = buf.value
            if not instance_id:
                continue
            battery = _property(h, data, KEY_BATTERY)
            connected = _property(h, data, KEY_CONNECTED)
            out.append({
                "id": instance_id,
                "name": _property(h, data, KEY_NAME) or "",
                "battery": int(battery) if isinstance(battery, int) else None,
                "connected": bool(connected) if connected is not None else None,
                "le": enumerator == "BTHLE",
                "root": bool(_ROOT.match(instance_id.upper())),
                "audio": any(u in instance_id.lower() for u in AUDIO_SERVICES),
            })
    finally:
        _setupapi.SetupDiDestroyDeviceInfoList(h)
    return out


def snapshot() -> Optional[Dict[str, object]]:
    """{"nodes": [...]}, or None when this route cannot be used."""
    if not _ok:
        return None
    try:
        nodes: List[Dict[str, object]] = []
        for enumerator in _ENUMERATORS:
            nodes += _nodes(enumerator)
        if not nodes:
            return None
        return {"nodes": nodes}
    except Exception:
        return None
