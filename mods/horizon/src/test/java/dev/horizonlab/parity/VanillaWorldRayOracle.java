package dev.horizonlab.parity;
import com.google.gson.*;
import java.io.*;
import java.lang.reflect.*;
import java.nio.file.*;
import java.util.*;
import net.minecraft.core.*;
import net.minecraft.core.registries.*;
import net.minecraft.tags.*;
import net.minecraft.world.entity.*;
import net.minecraft.world.level.*;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.state.*;
import net.minecraft.world.level.gamerules.*;
import net.minecraft.world.level.material.*;
import net.minecraft.world.phys.*;
import net.minecraft.world.phys.shapes.*;
/** Actual BlockGetter.clip with native context modes and controlled shape providers. */
public final class VanillaWorldRayOracle {
    static final class Stop extends RuntimeException {}
    static Object unsafe;static Method allocate;
    static <T>T make(Class<T> type){try{return type.cast(allocate.invoke(unsafe,type));}catch(Exception e){throw new AssertionError(e);}}
    static double number(JsonElement v){return Double.longBitsToDouble(Long.parseUnsignedLong(v.getAsString(),16));}
    static Vec3 vector(JsonElement v){var a=v.getAsJsonArray();return new Vec3(number(a.get(0)),number(a.get(1)),number(a.get(2)));}
    static String pos(BlockPos p){return p.getX()+" "+p.getY()+" "+p.getZ();}
    static VoxelShape shape(JsonElement v){var result=Shapes.empty();for(var value:v.getAsJsonArray()){var a=value.getAsJsonArray();result=Shapes.or(result,Shapes.box(number(a.get(0)),number(a.get(1)),number(a.get(2)),number(a.get(3)),number(a.get(4)),number(a.get(5))));}return result;}
    static final class Data {
        JsonObject f;PrintWriter out;int calls;State[] states;FluidState[] fluids;Rules rules;
        void query(String s){out.println(s);if(calls++==f.get("fail").getAsInt())throw new Stop();}
        int index(BlockPos p){var cells=f.getAsJsonObject("cells");var id=cells.get(pos(p));return id==null?0:id.getAsInt();}
        BlockState block(BlockPos p){query("block "+pos(p));return states[index(p)];}
        FluidState fluid(BlockPos p){query("fluid "+pos(p));return fluids[index(p)];}
    }
    static final class State extends BlockState {
        Data d;int id;VoxelShape[] shapes;State(){super(null,null,null);}
        boolean flag(String n){return d.f.getAsJsonArray("states").get(id).getAsJsonObject().get(n).getAsBoolean();}
        @Override public boolean is(TagKey<Block> tag){if(tag!=BlockTags.FALL_DAMAGE_RESETTING)throw new AssertionError();d.query("reset-tag "+id);return flag("reset");}
        @Override public boolean is(Block block){String n=block==Blocks.END_GATEWAY?"gateway":block==Blocks.END_PORTAL?"end":block==Blocks.NETHER_PORTAL?"nether":null;if(n==null)throw new AssertionError();d.query(n+" "+id);return flag(n);}
        @Override public VoxelShape getCollisionShape(BlockGetter w,BlockPos p,CollisionContext c){d.query("collider "+id+" "+pos(p));return shapes[0];}
        @Override public VoxelShape getShape(BlockGetter w,BlockPos p,CollisionContext c){d.query("outline "+id+" "+pos(p));return shapes[1];}
        @Override public VoxelShape getVisualShape(BlockGetter w,BlockPos p,CollisionContext c){d.query("visual "+id+" "+pos(p));return shapes[2];}
        @Override public VoxelShape getInteractionShape(BlockGetter w,BlockPos p){d.query("interaction "+id+" "+pos(p));return shapes[3];}
        @Override public VoxelShape getEntityInsideCollisionShape(BlockGetter w,BlockPos p,Entity e){d.query("entity-inside "+id+" "+pos(p));return shapes[0];}
        @Override public FluidState getFluidState(){return d.fluids[id];}
    }
    static final class Fluid extends FlowingFluid {
        Data d;int id;VoxelShape shape;
        Fluid(){super(null);}
        boolean flag(String n){return d.f.getAsJsonArray("states").get(id).getAsJsonObject().get(n).getAsBoolean();}
        @Override public boolean isSource(FluidState state){d.query("source "+id);return flag("source");}
        @Override protected boolean isEmpty(){d.query("empty "+id);return flag("empty");}
        @Override public Holder.Reference<net.minecraft.world.level.material.Fluid> builtInRegistryHolder(){d.query("water "+id);return (flag("water")?Fluids.WATER:Fluids.LAVA).builtInRegistryHolder();}
        @Override public VoxelShape getShape(FluidState state,BlockGetter w,BlockPos p){d.query("fluid-shape "+id+" "+pos(p));return shape;}
        @Override protected boolean canConvertToSource(net.minecraft.server.level.ServerLevel level){throw new AssertionError();}
        @Override protected int getSlopeFindDistance(LevelReader reader){throw new AssertionError();}
        @Override protected int getDropOff(LevelReader reader){throw new AssertionError();}
        @Override public int getTickDelay(LevelReader reader){throw new AssertionError();}
        @Override protected BlockState createLegacyBlock(FluidState state){throw new AssertionError();}
        @Override protected boolean canBeReplacedWith(FluidState state,BlockGetter world,BlockPos pos,FluidState other,Direction direction){throw new AssertionError();}
    }
    static final class Rules extends GameRules {
        Data d;Rules(){super(net.minecraft.world.flag.FeatureFlagSet.of());}
        @SuppressWarnings("unchecked") @Override public <T>T get(GameRule<T> rule){if(rule!=GameRules.PLAYERS_NETHER_PORTAL_DEFAULT_DELAY)throw new AssertionError();d.query("portal-delay");return (T)Integer.valueOf(d.f.get("delay").getAsInt());}
    }
    static final class ServerWorld extends net.minecraft.server.level.ServerLevel {
        Data d;ServerWorld(){super(null,null,null,null,null,null,List.of(),false);}
        @Override public BlockState getBlockState(BlockPos p){return d.block(p);}
        @Override public FluidState getFluidState(BlockPos p){return d.fluid(p);}
        @Override public GameRules getGameRules(){d.query("rules");return d.rules;}
    }
    static final class Actor extends Marker {
        Data d;Actor(){super(null,null);}
        @Override public boolean is(EntityType<?> type){if(type!=EntityTypes.PLAYER)throw new AssertionError();d.query("player");return d.f.get("player").getAsBoolean();}
        @Override public boolean isDescending(){return false;}
    }
    static final class FakePlayer extends net.minecraft.server.level.ServerPlayer {
        Data d;int resets;
        FakePlayer(){super(null,null,null,null);}
        @Override public void resetFallDistance(){d.query("reset");resets++;}
        @Override public net.minecraft.world.phys.AABB makeBoundingBox(Vec3 p){double h=0.6f/2;return new net.minecraft.world.phys.AABB(p.x-h,p.y,p.z-h,p.x+h,p.y+1.8f,p.z+h);}
        @Override public boolean is(TagKey<EntityType<?>> tag){return false;}
        @Override public net.minecraft.world.item.ItemStack getItemBySlot(EquipmentSlot slot){return net.minecraft.world.item.ItemStack.EMPTY;}
        @Override public net.minecraft.world.item.ItemStack getMainHandItem(){return net.minecraft.world.item.ItemStack.EMPTY;}
        @Override public boolean isDescending(){return false;}
    }
    static void setField(Object target,Class<?> owner,String name,Object value)throws Exception{var f=owner.getDeclaredField(name);var m=Class.forName("sun.misc.Unsafe").getMethod("objectFieldOffset",java.lang.reflect.Field.class);var off=(Long)m.invoke(unsafe,f);Class.forName("sun.misc.Unsafe").getMethod("putObject",Object.class,long.class,Object.class).invoke(unsafe,target,off,value);}
    /** `Item.getPlayerPOVHitResult`'s ray with `ClipContext.Fluid.SOURCE_ONLY` (`BucketItem.use`) among registered blocks. */
    static void bucket(Path input,Path output)throws Exception {
        var kept=FlowingFluid.class.getDeclaredField("shapes");kept.setAccessible(true);
        try(var out=new PrintWriter(Files.newBufferedWriter(output))){for(var line:Files.readAllLines(input)){
            var f=JsonParser.parseString(line).getAsJsonObject();
            if(f.get("fresh").getAsBoolean())for(var fluid:BuiltInRegistries.FLUID)if(fluid instanceof FlowingFluid)((Map<?,?>)kept.get(fluid)).clear();
            var cells=new HashMap<BlockPos,BlockState>();
            for(var value:f.getAsJsonArray("cells")){var c=value.getAsJsonArray();var name=c.get(3).getAsString();
                var block=BuiltInRegistries.BLOCK.stream().filter(b->BuiltInRegistries.BLOCK.getKey(b).getPath().equals(name)).findFirst().orElseThrow();
                var state=block.defaultBlockState();
                if(c.get(4).getAsBoolean())state=state.setValue(net.minecraft.world.level.block.state.properties.BlockStateProperties.WATERLOGGED,true);
                cells.put(new BlockPos(c.get(0).getAsInt(),c.get(1).getAsInt(),c.get(2).getAsInt()),state);}
            var world=(BlockGetter)Proxy.newProxyInstance(BlockGetter.class.getClassLoader(),new Class<?>[]{BlockGetter.class},(proxy,method,values)->{
                if(method.isDefault())return InvocationHandler.invokeDefault(proxy,method,values);
                var state=cells.getOrDefault(values[0],Blocks.AIR.defaultBlockState());
                return switch(method.getName()){case "getBlockState"->state;case "getFluidState"->state.getFluidState();default->throw new AssertionError(method);};});
            var e=f.getAsJsonArray("eye");var eye=new Vec3(e.get(0).getAsDouble(),e.get(1).getAsDouble(),e.get(2).getAsDouble());
            var end=eye.add(Vec3.directionFromRotation(f.get("pitch").getAsFloat(),f.get("yaw").getAsFloat()).scale(4.5));
            var hit=world.clip(new ClipContext(eye,end,ClipContext.Block.OUTLINE,ClipContext.Fluid.SOURCE_ONLY,CollisionContext.empty()));
            out.println(hit.getType()==HitResult.Type.MISS?"miss":pos(hit.getBlockPos())+" "+hit.getDirection().getSerializedName());
        }}
    }
    public static void main(String[] args)throws Exception {
        net.minecraft.SharedConstants.tryDetectVersion();net.minecraft.server.Bootstrap.bootStrap();var allocator=Class.forName("sun.misc.Unsafe");var field=allocator.getDeclaredField("theUnsafe");field.setAccessible(true);unsafe=field.get(null);allocate=allocator.getMethod("allocateInstance",Class.class);
        BuiltInRegistries.FLUID.prepareTagReload(new TagLoader.LoadResult<>(Registries.FLUID,Map.of(FluidTags.WATER,List.of(Fluids.WATER.builtInRegistryHolder())))).apply();var position=Entity.class.getDeclaredField("position");position.setAccessible(true);Path dir=Path.of(args[1]);
        try (var out = new PrintWriter(Files.newBufferedWriter(dir.resolve(args[0]+"-pick.txt")))) {
            var mob = make(net.minecraft.world.entity.monster.zombie.Zombie.class);
            mob.setYRot(90.0F);
            mob.yHeadRot = 0.0F;
            var look = mob.getViewVector(1.0F);
            out.println(look.x + " " + look.y + " " + look.z);
            var cell = new BlockPos(1, 64, 1);
            for (var liquid : List.of(Blocks.WATER, Blocks.LAVA)) {
                for (int level : new int[]{0, 4, 8}) {
                    if (level == 8 && liquid == Blocks.LAVA) continue;
                    var state = liquid.defaultBlockState().setValue(LiquidBlock.LEVEL, level);
                    var world = (BlockGetter)Proxy.newProxyInstance(BlockGetter.class.getClassLoader(),
                        new Class<?>[]{BlockGetter.class}, (proxy, method, values) -> {
                            if (method.isDefault()) return InvocationHandler.invokeDefault(proxy, method, values);
                            var block = cell.equals(values[0]) ? state : Blocks.AIR.defaultBlockState();
                            return switch (method.getName()) {
                                case "getBlockState" -> block;
                                case "getFluidState" -> block.getFluidState();
                                default -> throw new AssertionError(method);
                            };
                        });
                    for (var mode : ClipContext.Fluid.values()) {
                        var hit = world.clip(new ClipContext(new Vec3(1.5,65.5,1.5), new Vec3(1.5,63.5,1.5),
                            ClipContext.Block.OUTLINE, mode, CollisionContext.empty()));
                        out.println(hit.getType() == HitResult.Type.MISS ? "miss" : Double.toString(hit.getLocation().y));
                    }
                }
            }
        }
        bucket(dir.resolve("bucket-inputs.txt"),dir.resolve(args[0]+"-bucket.txt"));
        try(var out=new PrintWriter(Files.newBufferedWriter(dir.resolve(args[0]+".txt")));var lines=Files.lines(dir.resolve("inputs.txt"))){for(var line:(Iterable<String>)lines::iterator){
            var f=JsonParser.parseString(line).getAsJsonObject();var d=new Data();d.f=f;d.out=out;var entries=f.getAsJsonArray("states");d.states=new State[entries.size()];d.fluids=new FluidState[entries.size()];for(int i=0;i<entries.size();i++){var data=entries.get(i).getAsJsonObject();var s=make(State.class);s.d=d;s.id=i;s.shapes=new VoxelShape[]{shape(data.get("collider")),shape(data.get("outline")),shape(data.get("visual")),shape(data.get("interaction"))};d.states[i]=s;var fluid=make(Fluid.class);fluid.d=d;fluid.id=i;fluid.shape=shape(data.get("fluid_shape"));d.fluids[i]=new FluidState(fluid,new net.minecraft.world.level.block.state.properties.Property<?>[]{FlowingFluid.LEVEL},new Comparable<?>[]{data.has("amount")?data.get("amount").getAsInt():8});}
            d.rules=make(Rules.class);d.rules.d=d;BlockGetter world;if(f.get("server").getAsBoolean()){var w=make(ServerWorld.class);w.d=d;world=w;}else{world=(BlockGetter)Proxy.newProxyInstance(BlockGetter.class.getClassLoader(),new Class<?>[]{BlockGetter.class},(proxy,method,values)->{if(method.getName().equals("getBlockState"))return d.block((BlockPos)values[0]);if(method.getName().equals("getFluidState"))return d.fluid((BlockPos)values[0]);if(method.isDefault())return InvocationHandler.invokeDefault(proxy,method,values);throw new AssertionError(method);});}
            if(f.get("block_mode").getAsInt()==3){
                var w=make(ServerWorld.class);w.d=d;var player=make(FakePlayer.class);player.d=d;
                var fromV=vector(f.get("from"));position.set(player,fromV);player.setBoundingBox(player.makeBoundingBox(fromV));setField(player,Entity.class,"level",w);setField(player,Entity.class,"fluidInteraction",new net.minecraft.world.entity.EntityFluidInteraction());
                try{player.fallDamageResettingHack(vector(f.get("to")));out.println("fall "+player.resets);}catch(Stop e){out.println("error");}out.println("queries "+d.calls);continue;
            }
            CollisionContext context=CollisionContext.empty();if(f.get("entity").getAsBoolean()){var actor=make(Actor.class);actor.d=d;position.set(actor,Vec3.ZERO);context=CollisionContext.of(actor);}
            var c=new ClipContext(vector(f.get("from")),vector(f.get("to")),ClipContext.Block.values()[f.get("block_mode").getAsInt()],ClipContext.Fluid.values()[f.get("fluid_mode").getAsInt()],context);
            try{var hit=world.clip(c);var v=hit.getLocation();out.printf("hit %s %016x %016x %016x %s %s %s%n",hit.getType()==HitResult.Type.MISS,Double.doubleToLongBits(v.x),Double.doubleToLongBits(v.y),Double.doubleToLongBits(v.z),hit.getDirection().getSerializedName(),pos(hit.getBlockPos()),hit.isInside());}catch(Stop e){out.println("error");}out.println("queries "+d.calls);
        }}
    }
}
