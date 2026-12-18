package dev.horizonlab.parity;

import java.nio.file.Files;
import java.nio.file.Path;

/** Saved ItemStack components: decode with the pinned codec, then re-encode it. */
public final class VanillaComponentCodecOracle {
    public static void main(String[] args) throws Exception {
        ParityData.init();
        try (var out = Files.newBufferedWriter(Path.of(args[1]));
             var lines = Files.lines(Path.of(args[0]))) {
            for (var line : (Iterable<String>) lines::iterator) {
                if (line.isBlank()) continue;
                var parts = line.split("\t", 2);
                out.write(parts[0] + "\t" + ParityData.canon(ParityData.stack(parts[1])) + "\n");
            }
        }
    }
}
