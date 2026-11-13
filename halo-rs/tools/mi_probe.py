"""Standalone MI (mi.dll) probe - reproduces the exact call sequence used by
src/sensors.rs, one step per line, unelevated.  Used to localise the crash /
invalid-parameter point without touching the tray app.

Run:  python mi_probe.py
All MI_* calls are resolved through the function tables (same indices as the
Rust port), so a mismatch between the mi.h ABI and our struct order shows up
here as garbage pointers / crashes.
"""

import ctypes as C
import sys

mi = C.WinDLL("mi.dll")

MI_UINT32 = 5
MI_FLAG_IN = 1 << 13
MI_OK = 0


class Handle(C.Structure):
    _fields_ = [
        ("reserved1", C.c_uint64),
        ("reserved2", C.c_void_p),
        ("ft", C.c_void_p),
    ]


def ftslot(ft, index):
    """Read function pointer at table index."""
    arr = C.cast(ft, C.POINTER(C.c_void_p))
    return arr[index]


def step(msg):
    print(msg, flush=True)


def main():
    app = Handle()
    init = mi.MI_Application_InitializeV1
    init.restype = C.c_uint32
    init.argtypes = [C.c_uint32, C.c_wchar_p, C.POINTER(C.c_void_p), C.POINTER(Handle)]
    hr = init(0, None, None, C.byref(app))
    step("01 InitializeV1 hr=%#x ft=%#x" % (hr, app.ft or 0))
    if hr != MI_OK:
        return 1
    if not app.ft:
        step("01b null ft")
        return 1

    # MI_ApplicationFT: 0 Close, 1 NewSession, 2 NewHostedProvider, 3 NewInstance
    NewSession = C.WINFUNCTYPE(
        C.c_uint32,
        C.POINTER(Handle), C.c_wchar_p, C.c_wchar_p,
        C.c_void_p, C.c_void_p, C.POINTER(C.c_void_p), C.POINTER(Handle),
    )(ftslot(app.ft, 1))

    session = Handle()
    hr = NewSession(C.byref(app), None, None, None, None, None, C.byref(session))
    step("02 NewSession hr=%#x ft=%#x" % (hr, session.ft or 0))
    if hr != MI_OK:
        return 1

    # MI_SessionFT: 6 Invoke, 7 EnumerateInstances
    Enumerate = C.WINFUNCTYPE(
        C.c_uint32,
        C.POINTER(Handle), C.c_uint32, C.c_void_p,
        C.c_wchar_p, C.c_wchar_p, C.c_ubyte,
        C.c_void_p, C.POINTER(Handle),
    )(ftslot(session.ft, 7))

    eop = Handle()
    hr = Enumerate(C.byref(session), 0, None, "ROOT\\WMI", "LENOVO_OTHER_METHOD", 0, None, C.byref(eop))
    step("03 Enumerate submit hr=%#x op.ft=%#x" % (hr, eop.ft or 0))

    target = C.c_void_p()
    if eop.ft:
        GetInstanceOp = C.WINFUNCTYPE(
            C.c_uint32,
            C.POINTER(Handle), C.POINTER(C.c_void_p), C.POINTER(C.c_ubyte),
            C.POINTER(C.c_uint32), C.POINTER(C.c_wchar_p), C.POINTER(C.c_void_p),
        )(ftslot(eop.ft, 3))
        inst = C.c_void_p()
        more = C.c_ubyte(0)
        res = C.c_uint32(0xDEAD)
        errmsg = C.c_wchar_p()
        details = C.c_void_p()
        hr = GetInstanceOp(C.byref(eop), C.byref(inst), C.byref(more),
                           C.byref(res), C.byref(errmsg), C.byref(details))
        step("04 EnumGetInstance hr=%#x result=%#x inst=%#x more=%d err=%s"
             % (hr, res.value, inst.value or 0, more.value, errmsg.value))
        if inst.value:
            # MI_InstanceFT: 0 Clone, 2 Delete
            Clone = C.WINFUNCTYPE(C.c_uint32, C.c_void_p, C.POINTER(C.c_void_p))(ftslot(C.cast(inst, C.POINTER(C.c_void_p))[0], 0))
            owned = C.c_void_p()
            chr_ = Clone(inst, C.byref(owned))
            step("05 Clone hr=%#x owned=%#x" % (chr_, owned.value or 0))
            target = owned
        CloseOp = C.WINFUNCTYPE(C.c_uint32, C.POINTER(Handle))(ftslot(eop.ft, 0))
        CloseOp(C.byref(eop))
        step("06 op closed")

    # ---- the step that kills the tray app ----
    NewInstance = C.WINFUNCTYPE(
        C.c_uint32, C.POINTER(Handle), C.c_wchar_p, C.c_void_p, C.POINTER(C.c_void_p),
    )(ftslot(app.ft, 3))

    step("07 NewInstance('GetFeatureValue', classDecl=NULL) ...")
    params = C.c_void_p()
    hr = NewInstance(C.byref(app), "GetFeatureValue", None, C.byref(params))
    step("08 NewInstance hr=%#x params=%#x" % (hr, params.value or 0))

    if params.value:
        AddElement = C.WINFUNCTYPE(
            C.c_uint32, C.c_void_p, C.c_wchar_p, C.c_void_p, C.c_uint32, C.c_uint32,
        )(ftslot(C.cast(params, C.POINTER(C.c_void_p))[0], 8))
        val = C.c_uint64(0x05040000)
        step("09 AddElement('IDs') ...")
        hr = AddElement(params, "IDs", C.byref(val), MI_UINT32, MI_FLAG_IN)
        step("10 AddElement hr=%#x" % hr)

        Invoke = C.WINFUNCTYPE(
            C.c_uint32,
            C.POINTER(Handle), C.c_uint32, C.c_void_p,
            C.c_wchar_p, C.c_wchar_p, C.c_wchar_p,
            C.c_void_p, C.c_void_p, C.c_void_p, C.POINTER(Handle),
        )(ftslot(session.ft, 6))
        op = Handle()
        step("11 Invoke(instance-level) ...")
        hr = Invoke(C.byref(session), 0, None, "ROOT\\WMI", None, "GetFeatureValue",
                    target, params, None, C.byref(op))
        step("12 Invoke hr=%#x op.ft=%#x" % (hr, op.ft or 0))
        if op.ft:
            GetInstanceOp2 = C.WINFUNCTYPE(
                C.c_uint32,
                C.POINTER(Handle), C.POINTER(C.c_void_p), C.POINTER(C.c_ubyte),
                C.POINTER(C.c_uint32), C.POINTER(C.c_wchar_p), C.POINTER(C.c_void_p),
            )(ftslot(op.ft, 3))
            oi = C.c_void_p()
            more2 = C.c_ubyte(0)
            res2 = C.c_uint32(0xDEAD)
            em2 = C.c_wchar_p()
            dt2 = C.c_void_p()
            hr = GetInstanceOp2(C.byref(op), C.byref(oi), C.byref(more2),
                                C.byref(res2), C.byref(em2), C.byref(dt2))
            step("13 InvokeGetInstance hr=%#x result=%#x inst=%#x err=%s"
                 % (hr, res2.value, oi.value or 0, em2.value))
            if oi.value:
                GetElement = C.WINFUNCTYPE(
                    C.c_uint32, C.c_void_p, C.c_wchar_p, C.c_void_p,
                    C.POINTER(C.c_uint32), C.POINTER(C.c_uint32), C.POINTER(C.c_uint32),
                )(ftslot(C.cast(oi, C.POINTER(C.c_void_p))[0], 11))
                vout = C.c_uint64(0)
                ty = C.c_uint32(0)
                fl = C.c_uint32(0)
                idx = C.c_uint32(0)
                hr = GetElement(oi, "value", C.byref(vout), C.byref(ty), C.byref(fl), C.byref(idx))
                step("14 GetElement(value) hr=%#x type=%d value=%d" % (hr, ty.value, vout.value))
            CloseOp2 = C.WINFUNCTYPE(C.c_uint32, C.POINTER(Handle))(ftslot(op.ft, 0))
            CloseOp2(C.byref(op))
            step("15 op2 closed")

        Delete = C.WINFUNCTYPE(C.c_uint32, C.c_void_p)(ftslot(C.cast(params, C.POINTER(C.c_void_p))[0], 2))
        hr = Delete(params)
        step("16 params deleted hr=%#x" % hr)

    CloseSession = C.WINFUNCTYPE(C.c_uint32, C.POINTER(Handle), C.c_void_p, C.c_void_p)(ftslot(session.ft, 0))
    hr = CloseSession(C.byref(session), None, None)
    step("17 session closed hr=%#x" % hr)
    CloseApp = C.WINFUNCTYPE(C.c_uint32, C.POINTER(Handle))(ftslot(app.ft, 0))
    hr = CloseApp(C.byref(app))
    step("18 app closed hr=%#x" % hr)
    step("SURVIVED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
