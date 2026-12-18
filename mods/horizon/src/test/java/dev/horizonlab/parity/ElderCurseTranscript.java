package dev.horizonlab.parity;

import java.util.ArrayList;
import java.util.List;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.game.ClientboundDisguisedChatPacket;
import net.minecraft.network.protocol.game.ClientboundGameEventPacket;
import net.minecraft.network.protocol.game.ClientboundSystemChatPacket;
import net.minecraft.network.protocol.game.ClientboundUpdateMobEffectPacket;

/**
 * The elder guardians' curses on the player (ElderGuardian.customServerAiStep: GUARDIAN_ELDER_EFFECT, whose
 * parameter says whether ClientPacketListener.handleGameEvent plays the curse sound), per server-chat phase.
 */
final class ElderCurseTranscript implements PhasedTranscript {
    private final List<String> lines = new ArrayList<>();
    private String phase = "setup";
    private String pendingAck;
    private boolean done;

    @Override
    public void accept(Packet<?> packet) {
        String text = null;
        if (packet instanceof ClientboundSystemChatPacket p) text = p.content().getString();
        else if (packet instanceof ClientboundDisguisedChatPacket p) text = p.message().getString();
        if (text != null) {
            int at = text.lastIndexOf("elder_curse_");
            if (at >= 0) {
                String name = text.substring(at + "elder_curse_".length()).trim();
                if (name.equals("done")) {
                    done = true;
                } else if (!name.isEmpty() && name.indexOf(' ') < 0) {
                    phase = name;
                    pendingAck = "elder curse phase " + name;
                }
            }
        }
        if (packet instanceof ClientboundGameEventPacket p
                && p.getEvent() == ClientboundGameEventPacket.GUARDIAN_ELDER_EFFECT) {
            lines.add(phase + " curse " + p.getParam());
        }
        // The mining fatigue the curse applies, as MobEffectUtil sends it to the
        // cursed player: the fatigue itself, not only its apparition event.
        if (packet instanceof ClientboundUpdateMobEffectPacket p
                && "minecraft:mining_fatigue".equals(p.getEffect().getRegisteredName())) {
            lines.add(phase + " fatigue");
        }
    }

    @Override
    public String acknowledgement() {
        String ack = pendingAck;
        pendingAck = null;
        return ack;
    }

    @Override public boolean done() { return done; }
    @Override public List<String> lines() { return lines; }
    @Override public String request() { return "summon the elders"; }
    @Override public String record() { return "play-elder-curse"; }
}
