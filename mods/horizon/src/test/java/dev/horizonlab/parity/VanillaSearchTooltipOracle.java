package dev.horizonlab.parity;

import java.lang.reflect.Method;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.stream.Stream;
import net.minecraft.client.multiplayer.SessionSearchTrees;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.TooltipFlag;

/**
 * The search-tree lines {@code SessionSearchTrees.getTooltipLines} builds, one
 * stack (SNBT) per input line. That method is private, so it is called by
 * reflection: it flat-maps {@code ItemStack.getTooltipLines}, then maps each
 * component through {@code ChatFormatting.stripFormatting(getString()).trim()}
 * and drops the empties. The creative search builds it with the normal flag
 * as creative. Lines are joined by {@code " | "}; {@code "-"} when none.
 */
public final class VanillaSearchTooltipOracle {
    public static void main(String[] args) throws Exception {
        ParityData.init();
        var context = Item.TooltipContext.of(ParityData.lookup);
        var flag = TooltipFlag.Default.NORMAL.asCreative();
        Method getTooltipLines = SessionSearchTrees.class.getDeclaredMethod(
                "getTooltipLines", Stream.class, Item.TooltipContext.class, TooltipFlag.class);
        getTooltipLines.setAccessible(true);
        var output = new ArrayList<String>();
        for (String line : Files.readAllLines(Path.of(args[0]))) {
            if (line.isBlank() || line.startsWith("#")) continue;
            var stack = ParityData.stack(line);
            @SuppressWarnings("unchecked")
            var lines = ((Stream<String>) getTooltipLines.invoke(null, Stream.of(stack), context, flag)).toList();
            output.add(lines.isEmpty() ? "-" : String.join(" | ", lines));
        }
        Files.write(Path.of(args[1]), output);
    }
}
