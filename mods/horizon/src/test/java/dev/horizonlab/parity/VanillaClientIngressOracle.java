package dev.horizonlab.parity;

import io.netty.buffer.Unpooled;
import java.lang.reflect.Proxy;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Map;
import net.minecraft.SharedConstants;
import net.minecraft.core.RegistryAccess;
import net.minecraft.network.PacketProcessor;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.protocol.game.ClientGamePacketListener;
import net.minecraft.network.protocol.game.ClientboundBundlePacket;
import net.minecraft.network.protocol.game.ClientboundLevelChunkWithLightPacket;
import net.minecraft.network.protocol.game.ClientboundSetTimePacket;
import net.minecraft.server.Bootstrap;

/** Project the packets delivered by the real client processor onto two columns and game time. */
public final class VanillaClientIngressOracle {
    private final int[] columns = new int[2];
    private long time;

    private static ClientboundLevelChunkWithLightPacket column(Path dir, int index) throws Exception {
        var bytes = Files.readAllBytes(dir.resolve("column" + index));
        var buf = new RegistryFriendlyByteBuf(Unpooled.wrappedBuffer(bytes), RegistryAccess.EMPTY);
        try {
            buf.readVarInt(); // packet id
            return ClientboundLevelChunkWithLightPacket.STREAM_CODEC.decode(buf);
        } finally {
            buf.release();
        }
    }

    private ClientGamePacketListener listener() {
        var type = ClientGamePacketListener.class;
        return (ClientGamePacketListener) Proxy.newProxyInstance(type.getClassLoader(), new Class<?>[]{type},
            (self, method, args) -> {
                switch (method.getName()) {
                    case "shouldHandleMessage" -> { return true; }
                    case "handleBundlePacket" -> {
                        var bundle = (ClientboundBundlePacket) args[0];
                        for (var packet : bundle.subPackets()) packet.handle((ClientGamePacketListener) self);
                    }
                    case "handleLevelChunkWithLight" -> {
                        var packet = (ClientboundLevelChunkWithLightPacket) args[0];
                        var data = packet.chunkData().getReadBuffer();
                        try {
                            data.skipBytes(4); // LevelChunkSection.read: block and fluid counts
                            if (data.readByte() != 0) throw new AssertionError("expected a uniform section");
                            columns[packet.x()] = data.readVarInt();
                        } finally {
                            data.release();
                        }
                    }
                    case "handleSetTime" -> time = ((ClientboundSetTimePacket) args[0]).gameTime();
                    default -> throw new AssertionError(method);
                }
                return null;
            });
    }

    private String drain(PacketProcessor processor) {
        processor.processQueuedPackets();
        return columns[0] + " " + columns[1] + " " + time;
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var dir = Path.of(args[0]);
        var oracle = new VanillaClientIngressOracle();
        var client = oracle.listener();
        try (var processor = new PacketProcessor(Thread.currentThread())) {
            processor.scheduleIfPossible(client, column(dir, 1));
            processor.scheduleIfPossible(client, column(dir, 2));
            processor.scheduleIfPossible(client, new ClientboundBundlePacket(List.of(
                column(dir, 3), new ClientboundSetTimePacket(42, Map.of()))));
            processor.scheduleIfPossible(client, new ClientboundSetTimePacket(77, Map.of()));
            String first = oracle.drain(processor);
            // Supply the same two finite turns. Vanilla itself drains a live queue;
            // bounding arrivals during a decode is a Horizon-specific guarantee.
            processor.scheduleIfPossible(client, new ClientboundSetTimePacket(300, Map.of()));
            Files.write(dir.resolve("vanilla.txt"), List.of(first, oracle.drain(processor)));
        }
    }
}
