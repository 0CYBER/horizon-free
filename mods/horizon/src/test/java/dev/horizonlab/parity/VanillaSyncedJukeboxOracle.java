package dev.horizonlab.parity;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import java.nio.file.Files;
import java.nio.file.Path;
import net.minecraft.core.registries.Registries;
import net.minecraft.nbt.TagParser;
import net.minecraft.network.chat.Component;
import net.minecraft.world.item.JukeboxSong;
import net.minecraft.world.item.JukeboxSongs;

/** Registry definitions and the song a 26.3 client sees, including known-pack omission. */
public final class VanillaSyncedJukeboxOracle {
    private static JsonObject entry(String name, String data) throws Exception {
        JsonObject row = new JsonObject();
        row.addProperty("name", name);
        JukeboxSong song;
        if (data == null) {
            song = ParityData.access.lookupOrThrow(Registries.JUKEBOX_SONG).getOrThrow(JukeboxSongs.CAT).value();
        } else {
            row.addProperty("data", data);
            var decoded = JukeboxSong.DIRECT_CODEC.parse(ParityData.ops, TagParser.parseCompoundFully(data));
            if (!decoded.isSuccess()) return row;
            song = decoded.getOrThrow();
        }
        row.addProperty("sound", song.soundEvent().value().location().toString());
        row.addProperty("overlay", Component.translatable("record.nowPlaying", song.description()).getString());
        row.addProperty("comparator", song.comparatorOutput());
        int end = song.lengthInTicks();
        while (!song.hasFinished(end)) ++end;
        row.addProperty("end", end);
        return row;
    }

    public static void main(String[] args) throws Exception {
        ParityData.init();
        JsonArray rows = new JsonArray();
        rows.add(entry("pack:sunset", "{sound_event:{sound_id:'pack:sunset',range:48f},"
                + "description:{text:'Sun',extra:[{text:'set',bold:1b}]},length_in_seconds:1.01f,comparator_output:15}"));
        rows.add(entry("minecraft:cat", "{sound_event:'music_disc.13',description:'Remix',"
                + "length_in_seconds:2.5d,comparator_output:0b}"));
        rows.add(entry("minecraft:cat", null));
        rows.add(entry("pack:quiet", "{sound_event:{sound_id:'pack:unavailable'},"
                + "description:'Quiet',length_in_seconds:0.11f,comparator_output:2}"));
        String valid = "{sound_event:'music_disc.cat',description:'Broken',length_in_seconds:1f,comparator_output:2}";
        rows.add(entry("minecraft:cat", valid.replace("1f", "0f")));
        rows.add(entry("minecraft:cat", valid.replace("output:2", "output:16")));
        rows.add(entry("minecraft:cat", valid.replace("'Broken'", "{}")));
        rows.add(entry("minecraft:cat", valid.replace("'Broken'", "{text:123}")));
        rows.add(entry("minecraft:cat", valid.replace("'music_disc.cat'", "{sound_id:'Not Valid'}")));
        Files.writeString(Path.of(args[0]), rows.toString());
    }
}
