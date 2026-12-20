package dev.horizonlab.parity;

import java.io.PrintWriter;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.Holder;
import net.minecraft.core.particles.ParticleOptions;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.resources.Identifier;
import net.minecraft.sounds.SoundEvent;
import net.minecraft.sounds.SoundSource;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.player.Inventory;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.inventory.AbstractContainerMenu;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.level.LightLayer;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.EntityBlock;
import net.minecraft.world.level.block.entity.BaseContainerBlockEntity;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.material.FluidState;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.Vec3;

/**
 * Original oracle: the menu a storage block's block entity opens. Each input
 * line is a block id; its default state's block entity
 * (EntityBlock.newBlockEntity, marked removed so that opening counts no
 * opener) builds its menu with BaseContainerBlockEntity.createMenu(id,
 * inventory), the menu a server sends in ClientboundOpenScreenPacket. Prints
 * the menu's MenuType id and whether its first slot accepts a shulker box
 * (Slot.mayPlace).
 */
public final class VanillaStorageMenuOracle {
    /** A level with nothing in it: 26.4's ChestBlockEntity.createMenu reads
     * the block entity below the chest (the jukebox menu), so the entity
     * needs a level whose answer there is none. */
    static final class World extends Level {
        World() { super(null, null, null, null, false, 0); }
        @Override public long getGameTime() { return 0; }
        @Override public boolean isClientSide() { return false; }
        @Override public int getMinY() { return 0; }
        @Override public int getHeight() { return 0; }
        @Override public void blockEntityChanged(BlockPos p) {}
        @Override public void updateNeighbourForOutputSignal(BlockPos p, Block b) {}
        @Override public BlockState getBlockState(BlockPos p) { return Blocks.AIR.defaultBlockState(); }
        @Override public FluidState getFluidState(BlockPos p) { return getBlockState(p).getFluidState(); }
        @Override public int getBrightness(LightLayer layer, BlockPos p) { return 0; }
        @Override public net.minecraft.util.RandomSource getRandom() { return net.minecraft.util.RandomSource.create(); }
        @Override public BlockEntity getBlockEntity(BlockPos p) { return null; }
        @Override public net.minecraft.core.RegistryAccess registryAccess() { return ParityData.access; }
        @Override public void updateNeighborsAt(BlockPos p, Block b) {}
        @Override public void neighborShapeChanged(Direction d, BlockPos p, BlockPos q, BlockState s, int flags, int recursion) {}
        @Override public List<Entity> getEntities(Entity except, AABB a) { return List.of(); }
        @SuppressWarnings("unchecked")
        @Override public <T extends Entity> List<T> getEntitiesOfClass(Class<T> type, AABB a, java.util.function.Predicate<? super T> predicate) { return List.of(); }
        @Override public void playSound(Entity except, BlockPos p, SoundEvent s, SoundSource source, float volume, float pitch) {}
        @Override public void addParticle(ParticleOptions o, double x, double y, double z, double xd, double yd, double zd) {}
        @Override public net.minecraft.world.clock.ClockManager clockManager() { throw new UnsupportedOperationException(); }
        @Override public void destroyBlockProgress(int p0, BlockPos p1, int p2) { throw new UnsupportedOperationException(); }
        @Override public java.util.Collection dragonParts() { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.flag.FeatureFlagSet enabledFeatures() { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.attribute.EnvironmentAttributeSystem environmentAttributes() { throw new UnsupportedOperationException(); }
        @Override public void explode(Entity p0, net.minecraft.world.damagesource.DamageSource p1, net.minecraft.world.level.ExplosionDamageCalculator p2, double p3, double p4, double p5, float p6, boolean p7, Level.ExplosionInteraction p8, ParticleOptions p9, ParticleOptions p10, net.minecraft.util.random.WeightedList p11, Holder p12) { throw new UnsupportedOperationException(); }
        @Override public void gameEvent(Holder p0, Vec3 p1, net.minecraft.world.level.gameevent.GameEvent.Context p2) { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.ticks.LevelTickAccess getBlockTicks() { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.level.chunk.ChunkSource getChunkSource() { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.level.entity.LevelEntityGetter getEntities() { throw new UnsupportedOperationException(); }
        @Override public Entity getEntity(int p0) { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.ticks.LevelTickAccess getFluidTicks() { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.level.saveddata.maps.MapItemSavedData getMapData(net.minecraft.world.level.saveddata.maps.MapId p0) { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.level.storage.LevelData.RespawnData getRespawnData() { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.scores.Scoreboard getScoreboard() { throw new UnsupportedOperationException(); }
        @Override public int getSeaLevel() { throw new UnsupportedOperationException(); }
        @Override public Holder getUncachedBiome(int p0, int p1, int p2) { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.level.border.WorldBorder getWorldBorder() { throw new UnsupportedOperationException(); }
        @Override public void levelEvent(Entity p0, int p1, BlockPos p2, int p3) { throw new UnsupportedOperationException(); }
        @Override public void playSeededSound(Entity p0, Entity p1, Holder p2, SoundSource p3, float p4, float p5, long p6) { throw new UnsupportedOperationException(); }
        @Override public void playSeededSound(Entity p0, double p1, double p2, double p3, Holder p4, SoundSource p5, float p6, float p7, long p8) { throw new UnsupportedOperationException(); }
        @Override public List<? extends Player> players() { return List.of(); }
        @Override public net.minecraft.world.item.crafting.RecipeAccess recipeAccess() { throw new UnsupportedOperationException(); }
        @Override public void sendBlockUpdated(BlockPos p0, BlockState p1, BlockState p2, int p3) { throw new UnsupportedOperationException(); }
        @Override public void setRespawnData(net.minecraft.world.level.storage.LevelData.RespawnData p0) { throw new UnsupportedOperationException(); }
        @Override public net.minecraft.world.TickRateManager tickRateManager() { throw new UnsupportedOperationException(); }
    }

    static Object unsafe;
    static java.lang.reflect.Method allocate;

    /** A World with no constructor run: Level's constructor builds paletted
     * containers from the dimension's registries, which a stand-in lacks;
     * Unsafe allocation leaves only the overrides (no block entity below,
     * the real registry access) for createMenu to read. */
    static World world() throws Exception {
        return (World) allocate.invoke(unsafe, World.class);
    }

    static String menu(String id, Method createMenu) throws Exception {
        BlockState state = BuiltInRegistries.BLOCK.getValue(Identifier.parse(id)).defaultBlockState();
        BlockEntity entity = ((EntityBlock) state.getBlock()).newBlockEntity(BlockPos.ZERO, state);
        entity.setLevel(world());
        entity.setRemoved();
        Inventory inventory = new Inventory(null, null);
        var menu = (AbstractContainerMenu) createMenu.invoke((BaseContainerBlockEntity) entity, 0, inventory);
        boolean accepts = menu.getSlot(0).mayPlace(new ItemStack(Items.SHULKER_BOX));
        return BuiltInRegistries.MENU.getKey(menu.getType()) + (accepts ? " accepts" : " refuses") + " shulker_box";
    }

    public static void main(String[] args) throws Exception {
        ParityData.init();
        var field = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe");
        field.setAccessible(true);
        unsafe = field.get(null);
        allocate = unsafe.getClass().getMethod("allocateInstance", Class.class);
        Method createMenu = BaseContainerBlockEntity.class.getDeclaredMethod("createMenu", int.class, Inventory.class);
        createMenu.setAccessible(true);
        try (var out = new PrintWriter(Files.newBufferedWriter(Path.of(args[1]), StandardCharsets.UTF_8));
             var lines = Files.lines(Path.of(args[0]))) {
            for (String line : (Iterable<String>) lines::iterator) {
                try {
                    out.println(menu(line.strip(), createMenu));
                } catch (Exception e) {
                    System.err.println(line + ": " + e);
                    e.printStackTrace();
                    out.println("error");
                }
            }
        }
    }
}
