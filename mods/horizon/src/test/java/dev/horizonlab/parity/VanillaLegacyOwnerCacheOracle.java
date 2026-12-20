package dev.horizonlab.parity;

import com.google.gson.JsonParser;
import java.io.File;
import java.io.PrintWriter;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Optional;
import java.util.UUID;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.players.CachedUserNameToIdResolver;
import net.minecraft.server.players.OldUsersConverter;
import net.minecraft.server.players.PlayerList;

/**
 * Original oracle: a legacy mob owner name (a pre-1.16 `{Owner:"Name"}`) resolved by the real
 * {@code OldUsersConverter.convertMobOwnerIfNecessary} against a real
 * {@code CachedUserNameToIdResolver} loaded from the fixture usercache.json (args[0]), for the
 * query/join operations in args[1], printing {@code <name>\t<uuid>} per query to args[2].
 * The stub server is singleplayer and its profile repository knows nobody. Only cached and
 * joined names are queried: a miss is not compared, since the integrated resolver answers the
 * lowercased offline UUID where Horizon falls back to the name as written. A join is the cache {@code add} a
 * joined player gets, which stands ahead of the file's older entry for the name.
 */
public final class VanillaLegacyOwnerCacheOracle {
    static final class StubServer extends MinecraftServer {
        net.minecraft.server.Services stubServices;

        StubServer() {
            super(null, null, null, null, null, null, null, null, null, false, null, 0L);
        }

        @Override public net.minecraft.server.Services services() { return stubServices; }
        @Override public boolean isSingleplayer() { return true; }
        @Override public PlayerList getPlayerList() { return null; }
        @Override public CommandSourceStack createCommandSourceStack() { return null; }
        @Override public void onTickRateChanged() { }
        @Override protected boolean initServer() { return false; }
        @Override public net.minecraft.server.permissions.LevelBasedPermissionSet operatorUserPermissions() { return null; }
        @Override public net.minecraft.server.permissions.PermissionSet getFunctionCompilationPermissions() { return null; }
        @Override public boolean shouldRconBroadcast() { return false; }
        @Override protected net.minecraft.util.debugchart.SampleLogger getTickTimeLogger() { return null; }
        @Override public boolean isTickTimeLoggingEnabled() { return false; }
        @Override public net.minecraft.SystemReport fillServerSystemReport(net.minecraft.SystemReport r) { return r; }
        @Override public boolean isDedicatedServer() { return false; }
        @Override public int getRateLimitPacketsPerSecond() { return 0; }
        @Override public int getCommandSpamThresholdSeconds() { return 0; }
        @Override public int getChatSpamThresholdSeconds() { return 0; }
        @Override public boolean useNativeTransport() { return false; }
        @Override public boolean isPublished() { return false; }
        @Override public int getMaxPlayers() { return 0; }
        @Override public boolean shouldInformAdmins() { return false; }
        @Override public boolean isSingleplayerOwner(net.minecraft.server.players.NameAndId id) { return false; }
    }

    public static void main(String[] args) throws Exception {
        net.minecraft.SharedConstants.tryDetectVersion();
        net.minecraft.server.Bootstrap.bootStrap();
        var u = Class.forName("sun.misc.Unsafe");
        var uf = u.getDeclaredField("theUnsafe");
        uf.setAccessible(true);
        Object unsafe = uf.get(null);
        Method allocate = u.getMethod("allocateInstance", Class.class);
        var server = (StubServer) allocate.invoke(unsafe, StubServer.class);
        var repository = new com.mojang.authlib.GameProfileRepository() {
            @Override public void findProfilesByNames(String[] names, com.mojang.authlib.ProfileLookupCallback callback) { }
            @Override public Optional<com.mojang.authlib.services.response.NameAndId> findProfileByName(String name) {
                return Optional.empty();
            }
        };
        var cache = new CachedUserNameToIdResolver(repository, new File(args[0]));
        cache.resolveOfflineUsers(false);
        server.stubServices = new net.minecraft.server.Services(null, null, repository, cache, null);
        try (var out = new PrintWriter(Files.newBufferedWriter(Path.of(args[2]), StandardCharsets.UTF_8));
             var lines = Files.lines(Path.of(args[1]))) {
            for (var line : (Iterable<String>) lines::iterator) {
                if (line.isBlank()) continue;
                var c = JsonParser.parseString(line).getAsJsonObject();
                if (c.get("t").getAsString().equals("join")) {
                    cache.add(new net.minecraft.server.players.NameAndId(
                        UUID.fromString(c.get("uuid").getAsString()), c.get("name").getAsString()));
                    continue;
                }
                var owner = c.get("owner").getAsString();
                out.println(owner + "\t" + OldUsersConverter.convertMobOwnerIfNecessary(server, owner));
            }
        }
        System.exit(0);
    }
}
