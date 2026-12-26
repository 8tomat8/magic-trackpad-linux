// Ends a coasting scroll of mt2d when another window or desktop comes up (SPEC §14.5).
// 23 is SIGURG, the halt signal; it goes to the main process of mt2d.service.
function halt() {
    callDBus("org.freedesktop.systemd1", "/org/freedesktop/systemd1", "org.freedesktop.systemd1.Manager", "KillUnit", "mt2d.service", "main", 23);
}
workspace.windowActivated.connect(halt);
workspace.currentDesktopChanged.connect(halt);
