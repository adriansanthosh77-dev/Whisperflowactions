const { app, BrowserWindow, screen } = require('electron');

// Watch for parent Python process to exit (passed via --parent-pid arg)
const parentPid = parseInt(process.argv.find(a => a.startsWith('--parent-pid='))?.split('=')[1] || '0', 10);
if (parentPid > 0) {
  const pollInterval = setInterval(() => {
    try {
      process.kill(parentPid, 0);
    } catch {
      clearInterval(pollInterval);
      app.quit();
    }
  }, 2000);
}

// Get WebSocket port from args (passed by overlay.py)
const wsPort = parseInt(process.argv.find(a => a.startsWith('--ws-port='))?.split('=')[1] || '9223', 10);

app.whenReady().then(() => {
  const { width, height } = screen.getPrimaryDisplay().size;
  const win = new BrowserWindow({
    width, height, x: 0, y: 0,
    transparent: true, frame: false, alwaysOnTop: true,
    skipTaskbar: true, focusable: false, resizable: false,
    webPreferences: { nodeIntegration: true, contextIsolation: false }
  });
  win.loadFile('index.html');
  win.webContents.executeJavaScript(`window.WS_PORT = ${wsPort};`);
  win.setAlwaysOnTop(true, 'screen-saver');
  win.setIgnoreMouseEvents(true, { forward: true });
  win.on('closed', () => app.quit());
});
