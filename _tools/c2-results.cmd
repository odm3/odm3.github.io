@echo off
rem Windows entry point. macOS/Linux: _tools/c2-results. See c2_service.py for commands.
where py >nul 2>nul
if %errorlevel%==0 (py -3 "%~dp0c2_service.py" %*) else (python "%~dp0c2_service.py" %*)
