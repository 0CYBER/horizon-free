package dev.horizonlab.parity;

import com.google.gson.JsonParser;
import com.mojang.serialization.JsonOps;
import java.nio.file.Files;
import java.nio.file.Path;
import net.minecraft.resources.RegistryOps;
import net.minecraft.world.item.ItemStack;

/** Parse and re-encode optional stacks with the loaded vanilla registry. */
public final class VanillaItemJsonOracle {
    public static void main(String[] args) throws Exception {
        ParityData.init();
        var ops = RegistryOps.create(JsonOps.INSTANCE, ParityData.lookup);
        var codec = ItemStack.OPTIONAL_CODEC;
        try (var out = Files.newBufferedWriter(Path.of(args[1]))) {
            for (var line : Files.readAllLines(Path.of(args[0]))) {
                var parsed = codec.parse(ops, JsonParser.parseString(line)).result();
                out.write(parsed.map(stack -> codec.encodeStart(ops, stack).getOrThrow().toString()).orElse("null"));
                out.newLine();
            }
        }
    }
}
