@echo off
cd /d "%~dp0.."
python -m pip install -r requirements.txt pyinstaller
python -c "import tkinter" || goto :notk
python tools\make_icon.py halo.ico
python tools\make_version.py version_info.txt
python -m PyInstaller --noconfirm --onedir --windowed --noupx --name HaloBattery --icon halo.ico --version-file version_info.txt --hidden-import hid --hidden-import pystray._win32 halo_battery.pyw
echo.
echo Done: dist\HaloBattery\HaloBattery.exe (keep the whole HaloBattery folder together)
pause
exit /b 0

:notk
echo.
echo ERROR: this Python has no tkinter.
echo The menu in halo\flyout.py needs it; without tkinter PyInstaller silently drops it
echo and the right-click menu falls back to the old Win32 popup.
echo Install a full CPython build (python.org, "tcl/tk and IDLE" ticked) and rerun.
pause
exit /b 1
