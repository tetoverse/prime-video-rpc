@echo off
taskkill /F /IM prime-video-rpc.exe >nul 2>&1
echo Prime Video Discord RPC stopped.
timeout /t 2 >nul
