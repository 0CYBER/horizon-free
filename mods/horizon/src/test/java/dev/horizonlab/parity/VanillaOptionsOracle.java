package dev.horizonlab.parity;

import java.io.*;
import java.lang.reflect.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;
import net.minecraft.client.*;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.contents.TranslatableContents;
import net.minecraft.util.datafix.DataFixers;

/**
 * Loads each options.txt case through the real Options.load and writes it back
 * with Options.save, then dumps the key mapping table (order, defaults,
 * categories). The Minecraft instance is an uninitialised shell that only
 * supplies the data fixer.
 */
public final class VanillaOptionsOracle {
    /** Options.percentValueLabel is private static: replay it through reflection. */
    static final Method PERCENT_LABEL = percentLabelMethod();

    static Method percentLabelMethod() {
        try {
            Method m = Options.class.getDeclaredMethod("percentValueLabel", Component.class, double.class);
            m.setAccessible(true);
            return m;
        } catch (ReflectiveOperationException e) {
            throw new ExceptionInInitializerError(e);
        }
    }

    static Object percentLabel(double value) throws Exception {
        Component label = (Component) PERCENT_LABEL.invoke(null, Component.literal("Caption"), value);
        return ((TranslatableContents) label.getContents()).getArgs()[1];
    }

    /** The same message function used by OptionInstanceSliderButton.updateMessage. */
    @SuppressWarnings("unchecked")
    static String caption(OptionInstance<Double> option) throws Exception {
        Field field = OptionInstance.class.getDeclaredField("toString");
        field.setAccessible(true);
        var label = (java.util.function.Function<Double, Component>) field.get(option);
        return label.apply(option.get()).getString();
    }

    public static void main(String[] args) throws Exception {
        net.minecraft.SharedConstants.tryDetectVersion();
        net.minecraft.server.Bootstrap.bootStrap();
        var u = Class.forName("sun.misc.Unsafe");
        var uf = u.getDeclaredField("theUnsafe");
        uf.setAccessible(true);
        Object unsafe = uf.get(null);
        var allocate = u.getMethod("allocateInstance", Class.class);
        Minecraft shell = (Minecraft) allocate.invoke(unsafe, Minecraft.class);
        Field fixer = Minecraft.class.getDeclaredField("fixerUpper");
        fixer.setAccessible(true);
        fixer.set(shell, DataFixers.getDataFixer());
        Field instance = Minecraft.class.getDeclaredField("instance");
        instance.setAccessible(true);
        instance.set(null, shell);
        Path cases = Path.of(args[0]);
        Path work = Files.createTempDirectory("opts");
        List<Path> files = new ArrayList<>();
        try (var s = Files.list(cases)) {
            s.sorted().forEach(files::add);
        }
        try (var out = new PrintWriter(Files.newBufferedWriter(Path.of(args[1]), StandardCharsets.UTF_8))) {
            boolean first = true;
            for (Path file : files) {
                if (file.getFileName().toString().equals("percent.txt")) {
                    // One stored double per line: print percentValueLabel's
                    // whole-percent argument, the label's second translatable arg.
                    out.print("== percent.txt\n");
                    for (String line : Files.readString(file, StandardCharsets.UTF_8).split("\n")) {
                        String value = line.strip();
                        if (!value.isEmpty()) {
                            out.print(value + " " + percentLabel(Double.parseDouble(value)) + "\n");
                        }
                    }
                    continue;
                }
                Path target = work.resolve("options.txt");
                Files.deleteIfExists(target);
                if (!file.getFileName().toString().equals("absent.txt")) {
                    Files.copy(file, target);
                }
                Options options = new Options(shell, work.toFile());
                options.save();
                out.print("== " + file.getFileName() + "\n");
                out.print(Files.readString(target, StandardCharsets.UTF_8));
                if (file.getFileName().toString().startsWith("captions-")) {
                    for (var option : List.of(options.mouseWheelSensitivity(), options.chunkSectionFadeInTime(),
                            options.chatDelay(), options.notificationDisplayTime())) {
                        out.print(caption(option) + "\n");
                    }
                }
                if (first) {
                    first = false;
                    out.print("== keys\n");
                    for (KeyMapping k : options.keyMappings) {
                        out.print(k.getName() + " " + k.getDefaultKey().getName() + " " + k.getCategory().id().getPath() + " "
                            + (k instanceof ToggleKeyMapping) + "\n");
                    }
                }
            }
        }
        System.exit(0);
    }
}
