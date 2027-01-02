package dev.horizonlab.parity;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import net.minecraft.client.gui.Font;
import net.minecraft.client.gui.GuiGraphicsExtractor;
import net.minecraft.client.gui.GuiPipeline;
import net.minecraft.client.gui.navigation.ScreenRectangle;
import net.minecraft.client.gui.screens.inventory.tooltip.BelowOrAboveWidgetTooltipPositioner;
import net.minecraft.client.gui.screens.inventory.tooltip.DefaultTooltipPositioner;
import net.minecraft.client.gui.screens.inventory.tooltip.MenuTooltipPositioner;
import net.minecraft.network.chat.Component;
import net.minecraft.resources.Identifier;
import net.minecraft.util.FormattedCharSequence;
import org.joml.Matrix3x2fStack;

/**
 * Where vanilla draws a tooltip of plain lines: {@code setTooltipForNextFrame} then
 * {@code extractDeferredElements}, as a screen does it. One JSON case per input line; one output
 * line each, with the box its sprites fill and the top left of every line of text.
 */
public final class VanillaPlainTooltipOracle {
    public static final class Capture extends GuiGraphicsExtractor {
        int width, height;
        List<String> sprites, lines;

        private Capture() {
            super(null, null, 0, 0);
        }

        @Override
        public int guiWidth() {
            return this.width;
        }

        @Override
        public int guiHeight() {
            return this.height;
        }

        @Override
        public void nextStratum() {
        }

        @Override
        public void blitSprite(final GuiPipeline pipeline, final Identifier sprite, final int x, final int y, final int w, final int h) {
            this.sprites.add(x + "," + y + "," + w + "," + h);
        }

        @Override
        public void text(final Font font, final FormattedCharSequence text, final int x, final int y, final int color, final boolean shadow) {
            this.lines.add(x + "," + y);
        }
    }

    private static int[] ints(final JsonObject json, final String name) {
        JsonArray array = json.getAsJsonArray(name);
        int[] out = new int[array.size()];
        for (int i = 0; i < out.length; i++) {
            out[i] = array.get(i).getAsInt();
        }
        return out;
    }

    public static void main(final String[] args) throws Exception {
        ParityData.init();
        Font font = ParityFont.create(ParityFont.resources());
        Field instance = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe");
        instance.setAccessible(true);
        Object unsafe = instance.get(null);
        Method allocate = unsafe.getClass().getMethod("allocateInstance", Class.class);
        Field pose = GuiGraphicsExtractor.class.getDeclaredField("pose");
        pose.setAccessible(true);

        List<String> output = new ArrayList<>();
        for (String line : Files.readAllLines(Path.of(args[0]))) {
            JsonObject test = JsonParser.parseString(line).getAsJsonObject();
            int[] screen = ints(test, "screen");
            int[] cursor = ints(test, "cursor");
            int[] widget = ints(test, "widget");
            ScreenRectangle rectangle = new ScreenRectangle(widget[0], widget[1], widget[2], widget[3]);
            List<FormattedCharSequence> lines = new ArrayList<>();
            test.getAsJsonArray("lines").forEach(text -> lines.add(Component.literal(text.getAsString()).getVisualOrderText()));

            Capture graphics = (Capture) allocate.invoke(unsafe, Capture.class);
            pose.set(graphics, new Matrix3x2fStack(16));
            graphics.width = screen[0];
            graphics.height = screen[1];
            graphics.sprites = new ArrayList<>();
            graphics.lines = new ArrayList<>();
            var positioner = switch (test.get("place").getAsString()) {
                case "cursor" -> DefaultTooltipPositioner.INSTANCE;
                case "hovered" -> new MenuTooltipPositioner(rectangle);
                case "focused" -> new BelowOrAboveWidgetTooltipPositioner(rectangle);
                default -> throw new IllegalArgumentException(line);
            };
            graphics.setTooltipForNextFrame(font, lines, positioner, cursor[0], cursor[1], true);
            graphics.extractDeferredElements();
            output.add(String.join(" ", graphics.sprites.stream().distinct().toList()) + " | " + String.join(" ", graphics.lines));
        }
        Files.write(Path.of(args[1]), output);
    }
}
