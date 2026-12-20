package dev.horizonlab.parity;

import com.google.gson.*;
import java.io.*;
import java.lang.reflect.*;
import java.nio.file.*;
import net.minecraft.client.InputType;
import net.minecraft.client.Minecraft;
import net.minecraft.client.gui.components.inventory.SlotWidget;
import net.minecraft.client.gui.screens.Screen;
import net.minecraft.client.gui.screens.inventory.AbstractContainerScreen;
import net.minecraft.core.NonNullList;
import net.minecraft.world.SimpleContainer;
import net.minecraft.world.inventory.*;
import java.util.ArrayList;
import java.util.List;

/** The actual AbstractContainerScreen.getHoveredSlot, including its padded boundaries. */
public final class VanillaSlotHoverOracle {
    public static void main(String[] args) throws Exception {
        ParityData.init();
        Class<?> u = Class.forName("sun.misc.Unsafe");
        Field field = u.getDeclaredField("theUnsafe");
        field.setAccessible(true);
        VanillaContainerScreenOracle.unsafe = field.get(null);
        VanillaContainerScreenOracle.allocate = u.getMethod("allocateInstance", Class.class);
        Method hovered = AbstractContainerScreen.class.getDeclaredMethod("getHoveredSlot");
        hovered.setAccessible(true);
        Method setWidgets = AbstractContainerScreen.class.getDeclaredMethod("setSlotWidgets", List.class);
        setWidgets.setAccessible(true);
        var mc = VanillaContainerScreenOracle.alloc(Minecraft.class);
        VanillaContainerScreenOracle.put(mc, Minecraft.class, "lastInputType", InputType.MOUSE);
        var instance = Minecraft.class.getDeclaredField("instance");
        instance.setAccessible(true);
        instance.set(null, mc);
        var mouse = VanillaContainerScreenOracle.alloc(VanillaContainerScreenOracle.FakeMouse.class);
        VanillaContainerScreenOracle.put(mc, Minecraft.class, "mouseHandler", mouse);
        try (var out = new PrintWriter(Files.newBufferedWriter(Path.of(args[1])))) {
            for (String line : Files.readAllLines(Path.of(args[0]))) {
                JsonObject c = JsonParser.parseString(line).getAsJsonObject();
                var screen = VanillaContainerScreenOracle.alloc(VanillaContainerScreenOracle.Chest.class);
                var menu = VanillaContainerScreenOracle.alloc(ChestMenu.class);
                NonNullList<Slot> slots = NonNullList.create();
                for (var entry : c.getAsJsonArray("slots")) {
                    var s = entry.getAsJsonArray();
                    Slot slot = new Slot(new SimpleContainer(1), 0, s.get(1).getAsInt(), s.get(2).getAsInt(), Slot.Section.CONTAINER);
                    slot.index = s.get(0).getAsInt();
                    slots.add(slot);
                }
                VanillaContainerScreenOracle.put(menu, AbstractContainerMenu.class, "slots", slots);
                VanillaContainerScreenOracle.put(screen, AbstractContainerScreen.class, "menu", menu);
                VanillaContainerScreenOracle.put(screen, Screen.class, "minecraft", mc);
                VanillaContainerScreenOracle.put(screen, Screen.class, "children", new ArrayList<>());
                VanillaContainerScreenOracle.put(screen, Screen.class, "narratables", new ArrayList<>());
                VanillaContainerScreenOracle.put(screen, Screen.class, "renderables", new ArrayList<>());
                VanillaContainerScreenOracle.put(screen, AbstractContainerScreen.class, "slotGroups", new ArrayList<>());
                var widgets = new ArrayList<SlotWidget>();
                for (var s : slots) {
                    widgets.add(new SlotWidget(s, mc, 0, 0, 0, SlotWidget.defaultTooltip(mc)));
                }
                setWidgets.invoke(screen, widgets);
                for (var point : c.getAsJsonArray("points")) {
                    var p = point.getAsJsonArray();
                    mouse.x = p.get(0).getAsDouble();
                    mouse.y = p.get(1).getAsDouble();
                    var slot = (SlotWidget) hovered.invoke(screen);
                    out.println(slot == null ? -1 : slot.slot().index);
                }
            }
        }
    }
}
