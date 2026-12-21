package dev.horizonlab.parity;

import com.google.gson.JsonParser;
import com.mojang.serialization.JsonOps;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Optional;
import net.minecraft.SharedConstants;
import net.minecraft.core.HolderGetter;
import net.minecraft.core.Registry;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.core.registries.Registries;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.RegistryOps;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.Bootstrap;
import net.minecraft.util.EasingType;
import net.minecraft.util.KeyframeTrackSampler;
import net.minecraft.world.attribute.AmbientSounds;
import net.minecraft.world.attribute.EnvironmentAttribute;
import net.minecraft.world.attribute.modifier.AttributeModifier;
import net.minecraft.nbt.TagParser;
import net.minecraft.world.timeline.AttributeTrack;
import net.minecraft.world.timeline.Timeline;
import org.joml.Vector3fc;
import org.joml.Vector4fc;

/**
 * Easings through EasingType.CODEC, and attribute tracks through AttributeTrack's codec and
 * validatePeriod, sampled by KeyframeTrackSampler at given ticks and applied by their modifier
 * (what AttributeTrackSampler.applyTimeBased does with the clock's total ticks). Whole
 * timelines through Timeline.DIRECT_CODEC over a data pack's JSON, and Timeline.NETWORK_CODEC
 * over the NBT a server sends, with the vanilla registries loaded for their clock.
 */
public final class VanillaEnvironmentTimelineOracle {
    /** Holder-typed values (AmbientSounds' sound events) resolve by id only through
     * registry ops; plain JsonOps expects inline holders. The builtin sound registry
     * is the only lookup a track's values can name. */
    private static final RegistryOps<com.google.gson.JsonElement> OPS = RegistryOps.create(JsonOps.INSTANCE,
        new net.minecraft.core.HolderGetter.Provider() {
            @SuppressWarnings("unchecked")
            public <T> Optional<HolderGetter<T>> lookup(ResourceKey<? extends Registry<? extends T>> key) {
                return key.equals(Registries.SOUND_EVENT)
                    ? (Optional<HolderGetter<T>>) (Optional<?>) Optional.of(BuiltInRegistries.SOUND_EVENT)
                    : Optional.empty();
            }
        });

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var output = new ArrayList<String>();
        for (String line : Files.readAllLines(Path.of(args[0]))) {
            String[] f = line.split("\t");
            output.add(switch (f[0]) {
                case "ease" -> ease(f[1], Float.parseFloat(f[2]));
                case "track" -> track(f[1], f[2], f[3], f[4], f[5]);
                case "timeline" -> timeline(f[1], false);
                case "timeline_nbt" -> timeline(f[1], true);
                default -> throw new IllegalArgumentException(line);
            });
        }
        Files.write(Path.of(args[1]), output);
    }

    private static String ease(String json, float x) {
        var easing = EasingType.CODEC.parse(JsonOps.INSTANCE, JsonParser.parseString(json));
        return easing.isError() ? "error" : bits(easing.getOrThrow().apply(x));
    }

    @SuppressWarnings({"unchecked", "rawtypes"})
    private static String track(String id, String period, String trackJson, String baseJson, String ticks) {
        var attribute = (EnvironmentAttribute<Object>) BuiltInRegistries.ENVIRONMENT_ATTRIBUTE.getValue(Identifier.parse(id));
        Object base = attribute.valueCodec().parse(OPS, JsonParser.parseString(baseJson)).getOrThrow();
        var parsed = AttributeTrack.createCodec(attribute).parse(OPS, JsonParser.parseString(trackJson));
        Optional<Integer> periodTicks = period.equals("-") ? Optional.empty() : Optional.of(Integer.parseInt(period));
        if (parsed.isError()) {
            return "error";
        }
        AttributeTrack track = parsed.getOrThrow();
        if (periodTicks.isPresent() && AttributeTrack.validatePeriod(track, periodTicks.get()).isError()) {
            return "error";
        }
        AttributeModifier modifier = track.modifier();
        KeyframeTrackSampler sampler = track.argumentTrack().bakeSampler(periodTicks, modifier.argumentKeyframeLerp(attribute));
        // The keyframe ticks as the codec read them, then the samples.
        var out = new StringBuilder("keyframes=");
        out.append(String.join(",", track.argumentTrack().keyframes().stream()
            .map(k -> String.valueOf(((net.minecraft.util.Keyframe<?>) k).ticks())).toList())).append(' ');
        boolean first = true;
        for (String t : ticks.split(",")) {
            if (!first) {
                out.append(';');
            }
            first = false;
            out.append(format(modifier.apply(base, sampler.sample(Long.parseLong(t)))));
        }
        return out.toString();
    }

    private static boolean registries;

    /** The parsed period and track count, or "error" when the codec refuses it. */
    private static String timeline(String text, boolean network) throws Exception {
        if (!registries) {
            ParityData.init();
            registries = true;
        }
        var parsed = network
            ? Timeline.NETWORK_CODEC.parse(ParityData.ops, TagParser.parseCompoundFully(text))
            : Timeline.DIRECT_CODEC.parse(RegistryOps.create(JsonOps.INSTANCE, ParityData.lookup), JsonParser.parseString(text));
        if (parsed.isError()) {
            return "error";
        }
        Timeline timeline = parsed.getOrThrow();
        var markers = new java.util.TreeMap<String, String>();
        timeline.registerTimeMarkers((key, marker) -> markers.put(key.identifier().toString(),
            marker.ticks() + (marker.showInCommands() ? "*" : "")));
        return "period=" + timeline.periodTicks().map(String::valueOf).orElse("-") + " tracks=" + timeline.attributes().size()
            + " markers=" + String.join(",", markers.entrySet().stream().map(e -> e.getKey() + "@" + e.getValue()).toList());
    }

    private static String bits(float f) {
        return String.format("%08x", Float.floatToRawIntBits(f));
    }

    private static String format(Object value) {
        if (value instanceof AmbientSounds a) {
            // The evaluated configuration the handlers read, in the Rust probe's canonical
            // form (loop, mood, additions), not the record's toString.
            var out = new StringBuilder("loop=");
            out.append(a.loop().map(s -> s.value().location().toString()).orElse("-"));
            out.append(" mood=").append(a.mood().map(m -> m.soundEvent().value().location() + "," + m.tickDelay()
                + "," + m.blockSearchExtent() + "," + String.format("%016x", Double.doubleToRawLongBits(m.soundPositionOffset()))).orElse("-"));
            out.append(" additions=");
            if (a.additions().isEmpty()) {
                out.append("-");
            }
            for (int i = 0; i < a.additions().size(); i++) {
                if (i > 0) out.append('/');
                var addition = a.additions().get(i);
                out.append(addition.soundEvent().value().location())
                    .append(String.format(",%016x", Double.doubleToRawLongBits(addition.tickChance())));
            }
            return out.toString();
        }
        if (value instanceof Float f) {
            return bits(f);
        }
        if (value instanceof Vector4fc v) {
            return bits(v.x()) + " " + bits(v.y()) + " " + bits(v.z()) + " " + bits(v.w());
        }
        if (value instanceof Vector3fc v) {
            return bits(v.x()) + " " + bits(v.y()) + " " + bits(v.z());
        }
        return String.valueOf(value);
    }
}
