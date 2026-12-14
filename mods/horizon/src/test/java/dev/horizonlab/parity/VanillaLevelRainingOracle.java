package dev.horizonlab.parity;

import java.io.PrintWriter;
import java.lang.reflect.Method;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.function.Predicate;
import net.minecraft.core.BlockPos;
import net.minecraft.core.particles.ParticleOptions;
import net.minecraft.resources.ResourceKey;
import net.minecraft.sounds.SoundEvent;
import net.minecraft.sounds.SoundSource;
import net.minecraft.util.RandomSource;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.dimension.BuiltinDimensionTypes;
import net.minecraft.world.level.dimension.DimensionType;
import net.minecraft.world.level.material.FluidState;
import net.minecraft.world.phys.AABB;

/**
 * {@code Level.isRaining} ({@code canHaveWeather() && (double) getRainLevel(1.0F) > 0.2}):
 * the widening to double means a rain level of exactly {@code 0.2F} already rains.
 * {@code PlayerList.sendLevelInfo} sends a joiner the initial rain packets
 * exactly when it holds, whatever the raining flag says during a fade.
 * A stand-in level carries each real dimension type (loaded from the vanilla
 * data pack) and keys, with the rain level set through vanilla's own setter;
 * {@code isRaining}, {@code getRainLevel} and {@code canHaveWeather} are not
 * overridden. Input lines are {@code <dimension> <rain level f32 bits hex>};
 * the output names the dimension, the rain level at partial tick 1.0 and
 * whether it rains.
 */
public final class VanillaLevelRainingOracle {
    static Object unsafe;
    static Method allocate;

    @SuppressWarnings("unchecked")
    static <T> T make(Class<T> type) throws Exception { return (T) allocate.invoke(unsafe, type); }

    /** A level with a scripted dimension type and key; everything else throws or is empty. */
    static final class WeatherLevel extends Level {
        WeatherLevel() { super(null, null, null, null, false, false, 0L, 0); }
        DimensionType type;
        ResourceKey<Level> dimensionKey;

        @Override public DimensionType dimensionType() { return type; }
        @Override public ResourceKey<Level> dimension() { return dimensionKey; }
        @Override public long getGameTime() { return 0; }
        @Override public boolean isClientSide() { return false; }
        @Override public int getMinY() { return type.minY(); }
        @Override public int getHeight() { return type.height(); }
        @Override public void blockEvent(BlockPos p, Block block, int b0, int b1) {}
        @Override public void blockEntityChanged(BlockPos p) {}
        @Override public void updateNeighbourForOutputSignal(BlockPos p, Block block) {}
        @Override public BlockState getBlockState(BlockPos p) { return Blocks.AIR.defaultBlockState(); }
        @Override public FluidState getFluidState(BlockPos p) { return getBlockState(p).getFluidState(); }
        @Override public int getBrightness(net.minecraft.world.level.LightLayer layer, BlockPos p) { return 0; }
        @Override public RandomSource getRandom() { return null; }
        @Override public BlockEntity getBlockEntity(BlockPos p) { return null; }
        @Override public void updateNeighborsAt(BlockPos p, Block block) {}
        @Override public void neighborShapeChanged(net.minecraft.core.Direction dir, BlockPos p, BlockPos from, BlockState state, int flags, int limit) {}
        @Override public List<Entity> getEntities(Entity except, AABB bb) { return List.of(); }
        @SuppressWarnings("unchecked")
        @Override public <T extends Entity> List<T> getEntitiesOfClass(Class<T> type, AABB bb, Predicate<? super T> selector) { return List.of(); }
        @Override public void playSound(Entity except, BlockPos p, SoundEvent s, SoundSource source, float volume, float pitch) {}
        @Override public void addParticle(ParticleOptions o, double x, double y, double z, double xd, double yd, double zd) {}
        @Override public net.minecraft.world.clock.ClockManager clockManager() { throw new UnsupportedOperationException(); }
        @Override public void destroyBlockProgress(int p0, net.minecraft.core.BlockPos p1, int p2) { throw new UnsupportedOperationException(); }
        @Override public java.util.Collection dragonParts() { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.flag.FeatureFlagSet enabledFeatures() { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.attribute.EnvironmentAttributeSystem environmentAttributes() { throw new UnsupportedOperationException(); }
        @Override public void explode(net.minecraft.world.entity.Entity p0, net.minecraft.world.damagesource.DamageSource p1, net.minecraft.world.level.ExplosionDamageCalculator p2, double p3, double p4, double p5, float p6, boolean p7, net.minecraft.world.level.Level.ExplosionInteraction p8, net.minecraft.core.particles.ParticleOptions p9, net.minecraft.core.particles.ParticleOptions p10, net.minecraft.util.random.WeightedList p11, net.minecraft.core.Holder p12) { throw new UnsupportedOperationException(); }
        @Override public void gameEvent(net.minecraft.core.Holder p0, net.minecraft.world.phys.Vec3 p1, net.minecraft.world.level.gameevent.GameEvent.Context p2) { throw new UnsupportedOperationException(); }
        @Override public java.lang.String gatherChunkSourceStats() { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.ticks.LevelTickAccess getBlockTicks() { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.level.chunk.ChunkSource getChunkSource() { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.level.entity.LevelEntityGetter getEntities() { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.entity.Entity getEntity(int p0) { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.ticks.LevelTickAccess getFluidTicks() { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.level.saveddata.maps.MapItemSavedData getMapData(net.minecraft.world.level.saveddata.maps.MapId p0) { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.level.storage.LevelData.RespawnData getRespawnData() { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.scores.Scoreboard getScoreboard() { throw new UnsupportedOperationException(); }
        @Override public int getSeaLevel() { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.core.Holder getUncachedNoiseBiome(int p0, int p1, int p2) { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.level.border.WorldBorder getWorldBorder() { throw new UnsupportedOperationException(); }
        @Override public void levelEvent(net.minecraft.world.entity.Entity p0, int p1, net.minecraft.core.BlockPos p2, int p3) { throw new UnsupportedOperationException(); }
        @Override public void playSeededSound(net.minecraft.world.entity.Entity p0, net.minecraft.world.entity.Entity p1, net.minecraft.core.Holder p2, net.minecraft.sounds.SoundSource p3, float p4, float p5, long p6) { throw new UnsupportedOperationException(); }
        @Override public void playSeededSound(net.minecraft.world.entity.Entity p0, double p1, double p2, double p3, net.minecraft.core.Holder p4, net.minecraft.sounds.SoundSource p5, float p6, float p7, long p8) { throw new UnsupportedOperationException(); }
        @Override public java.util.List players() { return List.of(); }
        @Override public net.minecraft.world.item.crafting.RecipeAccess recipeAccess() { throw new UnsupportedOperationException(); }
        @Override public void sendBlockUpdated(net.minecraft.core.BlockPos p0, net.minecraft.world.level.block.state.BlockState p1, net.minecraft.world.level.block.state.BlockState p2, int p3) { throw new UnsupportedOperationException(); }
        @Override public void setRespawnData(net.minecraft.world.level.storage.LevelData.RespawnData p0) { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.TickRateManager tickRateManager() { throw new UnsupportedOperationException(); }
    }

    public static void main(String[] args) throws Exception {
        ParityData.init();
        var allocator = Class.forName("sun.misc.Unsafe");
        var theUnsafe = allocator.getDeclaredField("theUnsafe");
        theUnsafe.setAccessible(true);
        unsafe = theUnsafe.get(null);
        allocate = allocator.getMethod("allocateInstance", Class.class);
        var overworld = VanillaBlockUpdateOracle.loadDimensionType(BuiltinDimensionTypes.OVERWORLD);
        var nether = VanillaBlockUpdateOracle.loadDimensionType(BuiltinDimensionTypes.NETHER);
        var end = VanillaBlockUpdateOracle.loadDimensionType(BuiltinDimensionTypes.END);
        var level = make(WeatherLevel.class);
        try (var out = new PrintWriter(Files.newBufferedWriter(Path.of(args[1])));
             var lines = Files.lines(Path.of(args[0]))) {
            int index = 0;
            for (String line : (Iterable<String>) lines::iterator) {
                String[] p = line.split(" ");
                switch (p[0]) {
                    case "the_nether" -> { level.type = nether; level.dimensionKey = Level.NETHER; }
                    case "the_end" -> { level.type = end; level.dimensionKey = Level.END; }
                    default -> { level.type = overworld; level.dimensionKey = Level.OVERWORLD; }
                }
                float rain = Float.intBitsToFloat(Integer.parseUnsignedInt(p[1], 16));
                level.setRainLevel(rain);
                out.printf("%d %s %s %08x %d%n", index++, p[0], p[1],
                    Float.floatToRawIntBits(level.getRainLevel(1.0F)), level.isRaining() ? 1 : 0);
            }
        }
    }
}
