# Entities, players and commands

Pages for mods that work with players, mobs and other entities, and with the server's commands and services.

On the server, `player.gaze_hits(host, 16.0)` finds entity boxes along the player's current view,
nearest first. The ray stops at the first block outline. Use the first hit for
the nearest entity or filter the list for your mod's targets. An empty list means there was no
hit. `None` means the read was unavailable, such as when the ray reaches an unloaded column.

<!-- section-pages -->
