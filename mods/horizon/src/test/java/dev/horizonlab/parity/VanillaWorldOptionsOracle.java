package dev.horizonlab.parity;

import io.netty.buffer.Unpooled;
import java.lang.reflect.*;
import java.net.*;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HexFormat;
import java.util.List;
import java.util.Map;
import net.minecraft.SharedConstants;
import net.minecraft.client.Minecraft;
import net.minecraft.client.gui.Font;
import net.minecraft.client.gui.Gui;
import net.minecraft.client.gui.components.EditBox;
import net.minecraft.client.gui.screens.WorldOptionsScreen;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.core.registries.Registries;
import net.minecraft.network.FriendlyByteBuf;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.contents.TranslatableContents;
import net.minecraft.network.protocol.game.ClientboundGameRuleValuesPacket;
import net.minecraft.network.protocol.game.ServerboundChangeDifficultyPacket;
import net.minecraft.network.protocol.game.ServerboundLockDifficultyPacket;
import net.minecraft.network.protocol.game.ServerboundSetGameRulePacket;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.MinecraftServer;
import net.minecraft.util.HttpUtil;
import net.minecraft.world.Difficulty;

/**
 * Encode the same settings through the pinned game's own StreamCodecs, and
 * run its WorldOptionsScreen port logic: tryParsePort on an allocated
 * screen (initialPort set per case) and updatePortControlsState toggles on
 * a real EditBox. HELD/FREE are this process's own bound and just-freed
 * ports, so the concrete numbers differ per side and the output names
 * them by role, exactly as the Rust probe does.
 */
public final class VanillaWorldOptionsOracle {
    static Font font;
    static Object unsafe;
    static Method allocate;
    static ServerSocket heldSocket;
    static int heldPort;
    static int freePort;
    static Object invalidPort;
    static Object unavailablePort;
    static Method tryParse;
    static Method updatePortControls;
    static Field initialPortF;
    static Field initialScopeF;
    static Field wantedScopeF;
    static Field portF;
    static Field portEditF;
    static Field editEditableF;
    static Field widgetFocusedF;
    static Object parseScreen;

    /** EditBox.setEditable on a focused box calls Minecraft's text-input
     * hook; the stub client only has to let that call land nowhere. */
    static final class NoTextInput extends com.mojang.blaze3d.platform.TextInputManager {
        NoTextInput() { super(null); }
        @Override public void onTextInputFocusChange(Object owner, boolean focused) { }
        @Override public void setTextInputArea(int x0, int y0, int x1, int y1) { }
    }

    static void put(Object target, Class<?> owner, String name, Object value) throws Exception {
        Field f = owner.getDeclaredField(name);
        f.setAccessible(true);
        long offset = (long) unsafe.getClass().getMethod("objectFieldOffset", Field.class).invoke(unsafe, f);
        unsafe.getClass().getMethod("putObject", Object.class, long.class, Object.class).invoke(unsafe, target, offset, value);
    }

    static void initPorts() throws Exception {
        if (font != null) return;
        SharedConstants.tryDetectVersion();
        font = ParityFont.create(ParityFont.resources());
        var unsafeField = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe");
        unsafeField.setAccessible(true);
        unsafe = unsafeField.get(null);
        allocate = unsafe.getClass().getMethod("allocateInstance", Class.class);
        Object mc = allocate.invoke(unsafe, Minecraft.class);
        put(mc, Minecraft.class, "textInputManager", new NoTextInput());
        put(mc, Minecraft.class, "gui", allocate.invoke(unsafe, Gui.class));
        Field instance = Minecraft.class.getDeclaredField("instance");
        instance.setAccessible(true);
        instance.set(null, mc);
        heldSocket = new ServerSocket(0, 50, InetAddress.getByName("127.0.0.1"));
        heldPort = heldSocket.getLocalPort();
        try (var socket = new ServerSocket(0, 50, InetAddress.getByName("127.0.0.1"))) {
            freePort = socket.getLocalPort();
        }
        tryParse = WorldOptionsScreen.class.getDeclaredMethod("tryParsePort", String.class);
        tryParse.setAccessible(true);
        updatePortControls = WorldOptionsScreen.class.getDeclaredMethod("updatePortControlsState");
        updatePortControls.setAccessible(true);
        initialPortF = WorldOptionsScreen.class.getDeclaredField("initialPort");
        initialPortF.setAccessible(true);
        initialScopeF = WorldOptionsScreen.class.getDeclaredField("initialMultiplayerScope");
        initialScopeF.setAccessible(true);
        wantedScopeF = WorldOptionsScreen.class.getDeclaredField("wantedMultiplayerScope");
        wantedScopeF.setAccessible(true);
        portF = WorldOptionsScreen.class.getDeclaredField("port");
        portF.setAccessible(true);
        portEditF = WorldOptionsScreen.class.getDeclaredField("portEdit");
        portEditF.setAccessible(true);
        var invalid = WorldOptionsScreen.class.getDeclaredField("INVALID_PORT");
        invalid.setAccessible(true);
        invalidPort = invalid.get(null);
        var unavailable = WorldOptionsScreen.class.getDeclaredField("PORT_UNAVAILABLE");
        unavailable.setAccessible(true);
        unavailablePort = unavailable.get(null);
        editEditableF = EditBox.class.getDeclaredField("isEditable");
        editEditableF.setAccessible(true);
        widgetFocusedF = net.minecraft.client.gui.components.AbstractWidget.class.getDeclaredField("focused");
        widgetFocusedF.setAccessible(true);
        parseScreen = allocScreen();
    }

    static Object allocScreen() throws Exception {
        Object screen = allocate.invoke(unsafe, WorldOptionsScreen.class);
        var box = new EditBox(font, 0, 0, 150, 20, Component.literal("Port"));
        portEditF.set(screen, box);
        return screen;
    }

    static EditBox boxOf(Object screen) throws Exception {
        return (EditBox) portEditF.get(screen);
    }

    static String resolve(String spec) {
        return switch (spec) {
            case "HELD" -> String.valueOf(heldPort);
            case "FREE" -> String.valueOf(freePort);
            case "EMPTY" -> "";
            case "BLANK" -> " ";
            default -> spec;
        };
    }

    static int initialPort(String spec) {
        return switch (spec) {
            case "HELD" -> heldPort;
            case "FREE" -> freePort;
            default -> 0;
        };
    }

    static String errorToken(Component err) {
        if (err == null) return "-";
        if (err == invalidPort) return "invalid";
        if (err == unavailablePort) return "unavailable";
        if (err.getContents() instanceof TranslatableContents contents) return "other:" + contents.getKey();
        return "other:" + err.getContents().getClass().getSimpleName();
    }

    /** {token, error} for one tryParsePort(value), in the probe's role tokens. */
    static String[] parseTokens(Object screen, String value, int initial) throws Exception {
        initialPortF.setInt(screen, initial);
        var err = (Component) tryParse.invoke(screen, value);
        String error = errorToken(err);
        if (err != null) return new String[] {"-", error};
        int port = portF.getInt(screen);
        String token;
        if (value.isBlank()) {
            token = port >= 1024 && port <= 65535 && HttpUtil.isPortAvailable(port) ? "FRESH" : "parsed:" + port;
        } else if (port == heldPort && initial == heldPort) {
            token = "PUBLISHED";
        } else if (port == freePort) {
            token = "FREE";
        } else if (port == heldPort) {
            token = "HELD";
        } else {
            token = "parsed:" + port;
        }
        return new String[] {token, error};
    }

    static String state(Object screen, int initial) throws Exception {
        var box = boxOf(screen);
        String value = box.getValue();
        String shown;
        if (value.isEmpty()) shown = "EMPTY";
        else if (value.equals(String.valueOf(heldPort))) shown = "HELD";
        else if (value.equals(String.valueOf(freePort))) shown = "FREE";
        else shown = value;
        var tokens = parseTokens(screen, value, initial);
        return "v=" + shown + ",e=" + (editEditableF.getBoolean(box) ? 1 : 0)
            + ",f=" + (box.isFocused() ? 1 : 0) + ",p=" + tokens[0] + ",err=" + tokens[1];
    }

    static String parseCase(String[] fields) throws Exception {
        int initial = initialPort(fields[2]);
        var tokens = parseTokens(parseScreen, resolve(fields[1]), initial);
        return "parse p=" + tokens[0] + " e=" + tokens[1];
    }

    static String toggleCase(String[] fields) throws Exception {
        boolean openedLan = fields[1].equals("1");
        int initial = initialPort(fields[2]);
        Object screen = allocScreen();
        var opened = openedLan ? MinecraftServer.MultiplayerScope.LAN : MinecraftServer.MultiplayerScope.OFF;
        initialScopeF.set(screen, opened);
        wantedScopeF.set(screen, opened);
        initialPortF.setInt(screen, initial);
        portF.setInt(screen, openedLan ? initial : 0);
        boxOf(screen).setValue(openedLan ? String.valueOf(initial) : "");
        updatePortControls.invoke(screen);
        var states = new ArrayList<String>();
        states.add(state(screen, initial));
        for (String step : fields[3].split(",")) {
            if (step.equals("on") || step.equals("off")) {
                wantedScopeF.set(screen, step.equals("on") ? MinecraftServer.MultiplayerScope.LAN : MinecraftServer.MultiplayerScope.OFF);
                updatePortControls.invoke(screen);
            } else if (step.equals("focus")) {
                widgetFocusedF.setBoolean(boxOf(screen), true);
            } else if (step.startsWith("edit:")) {
                boxOf(screen).setValue(resolve(step.substring(5)));
            } else {
                throw new IllegalArgumentException(step);
            }
            states.add(state(screen, initial));
        }
        return "toggle " + fields[1] + " " + String.join(";", states);
    }

    public static void main(String[] args) throws Exception {
        var output = new ArrayList<String>();
        for (String line : Files.readAllLines(Path.of(args[0]))) {
            String[] fields = line.split("\t", -1);
            if (fields[0].equals("parse") || fields[0].equals("toggle")) {
                initPorts();
                output.add(fields[0].equals("parse") ? parseCase(fields) : toggleCase(fields));
                continue;
            }
            var buffer = new FriendlyByteBuf(Unpooled.buffer());
            switch (fields[0]) {
                case "difficulty" -> ServerboundChangeDifficultyPacket.STREAM_CODEC.encode(buffer,
                    new ServerboundChangeDifficultyPacket(Difficulty.byId(Integer.parseInt(fields[1]))));
                case "lock" -> ServerboundLockDifficultyPacket.STREAM_CODEC.encode(buffer,
                    new ServerboundLockDifficultyPacket(Boolean.parseBoolean(fields[1])));
                case "set", "values" -> {
                    // 26.4.1 sends the rule as a registry id, so the packet needs the built-in registries.
                    SharedConstants.tryDetectVersion();
                    Bootstrap.bootStrap();
                    var rule = fields.length == 1 ? null
                        : ResourceKey.create(Registries.GAME_RULE, Identifier.withDefaultNamespace(fields[1]));
                    var entries = fields.length == 1 ? List.<ServerboundSetGameRulePacket.Entry>of()
                        : List.of(new ServerboundSetGameRulePacket.Entry(
                            BuiltInRegistries.GAME_RULE.get(rule).orElseThrow(), fields[2]));
                    if (fields[0].equals("set")) {
                        var registryBuffer = new RegistryFriendlyByteBuf(buffer,
                            RegistryAccess.fromRegistryOfRegistries(BuiltInRegistries.REGISTRY));
                        ServerboundSetGameRulePacket.STREAM_CODEC.encode(registryBuffer,
                            new ServerboundSetGameRulePacket(entries));
                    } else {
                        var values = entries.isEmpty() ? Map.<ResourceKey<net.minecraft.world.level.gamerules.GameRule<?>>, String>of()
                            : Map.of(rule, entries.getFirst().value());
                        ClientboundGameRuleValuesPacket.STREAM_CODEC.encode(buffer,
                            new ClientboundGameRuleValuesPacket(values));
                    }
                }
                default -> throw new IllegalArgumentException(line);
            }
            byte[] bytes = new byte[buffer.readableBytes()];
            buffer.readBytes(bytes);
            output.add(HexFormat.of().formatHex(bytes));
            buffer.release();
        }
        Files.write(Path.of(args[1]), output);
    }
}
