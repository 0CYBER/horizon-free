package dev.horizonlab.parity;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import net.minecraft.client.Minecraft;
import net.minecraft.client.gui.components.Tooltip;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.TooltipFlag;

/** Count the visible Ms in each title row after vanilla has split an inventory tooltip. */
public final class VanillaTooltipWrapOracle {
    public static void main(String[] args) throws Exception {
        ParityData.init();
        // Tooltip.toCharSequence only needs the client's font. Use the actual glyph
        // providers without opening a window or stitching a texture atlas.
        var field = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe");
        field.setAccessible(true);
        var unsafe = field.get(null);
        var client = (Minecraft) unsafe.getClass().getMethod("allocateInstance", Class.class).invoke(unsafe, Minecraft.class);
        var font = Minecraft.class.getDeclaredField("font");
        font.setAccessible(true);
        font.set(client, ParityFont.createDefault(ParityFont.resources(Path.of(args[0]))));

        var context = Item.TooltipContext.of(ParityData.lookup);
        var results = new ArrayList<String>();
        for (String snbt : Files.readAllLines(Path.of(args[1]))) {
            var stack = ParityData.stack(snbt);
            var lines = stack.getTooltipLines(context, null, TooltipFlag.Default.NORMAL);
            var tooltip = Tooltip.createForItem(lines, stack);
            var rows = new ArrayList<Integer>();
            for (var row : tooltip.toCharSequence(client)) {
                var text = new StringBuilder();
                row.accept((index, style, codepoint) -> {
                    text.appendCodePoint(codepoint);
                    return true;
                });
                rows.add(text.toString().strip().length());
            }
            results.add(rows.toString());
        }
        Files.write(Path.of(args[2]), results);
    }
}
