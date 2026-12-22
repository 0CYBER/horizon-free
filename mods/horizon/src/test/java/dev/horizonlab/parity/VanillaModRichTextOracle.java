package dev.horizonlab.parity;

import com.google.gson.JsonParser;
import com.mojang.serialization.JsonOps;
import java.nio.file.Files;
import java.nio.file.Path;
import net.minecraft.network.chat.ComponentSerialization;
import net.minecraft.resources.RegistryOps;

/** Data-pack text components: decode with the pinned codec, then re-encode it. */
public final class VanillaModRichTextOracle {
    public static void main(String[] args) throws Exception {
        ParityData.init();
        var ops = RegistryOps.create(JsonOps.INSTANCE, ParityData.lookup);
        try (var out = Files.newBufferedWriter(Path.of(args[1]));
             var lines = Files.lines(Path.of(args[0]))) {
            for (var line : (Iterable<String>) lines::iterator) {
                if (line.isBlank()) continue;
                var parts = line.split("\t", 2);
                var decoded = ComponentSerialization.CODEC.parse(ops, JsonParser.parseString(parts[1]));
                var result = decoded.isError() ? "ERR" : ComponentSerialization.CODEC
                    .encodeStart(ops, decoded.getOrThrow()).getOrThrow().toString();
                out.write(parts[0] + "\t" + result + "\n");
            }
        }
    }
}
