// Plasma runs each layout update script once per user, for a new panel too.
// A panel without saved launchers uses Plasma's built-in list, which pins
// Discover even where it is not installed (a blank icon) and no terminal.
panels().forEach(panel => panel.widgetIds.forEach(id => {
    const widget = panel.widgetById(id);
    if (["org.kde.plasma.icontasks", "org.kde.plasma.taskmanager"].indexOf(widget.type) === -1)
        return;
    widget.currentConfigGroup = ["General"];
    if (String(widget.readConfig("launchers", "")).length > 0)
        return;
    // Arch workspaces that began as a terminal have Foot and no Konsole.
    const terminal = applicationExists("org.kde.konsole.desktop") ? "org.kde.konsole" : "foot";
    const launchers = ["systemsettings", terminal, "org.kde.discover"]
        .filter(app => applicationExists(app + ".desktop"))
        .map(app => "applications:" + app + ".desktop");
    widget.writeConfig("launchers", launchers.concat(["preferred://filemanager", "preferred://browser"]));
}));
