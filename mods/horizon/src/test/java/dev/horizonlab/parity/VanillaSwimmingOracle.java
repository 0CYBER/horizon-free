package dev.horizonlab.parity;
import com.google.gson.*;import java.io.*;import java.lang.reflect.*;import java.nio.file.*;import java.util.*;
import net.minecraft.core.*;import net.minecraft.core.registries.*;import net.minecraft.tags.*;import net.minecraft.world.entity.*;import net.minecraft.world.entity.player.*;import net.minecraft.world.level.*;import net.minecraft.world.level.material.*;
/** Actual Entity/Player swimming transitions and fluid status queries. */
public final class VanillaSwimmingOracle {
    static final class Stop extends RuntimeException {}
    static Field position,abilities,eyeHeight,interactionField;
    static float single(JsonElement v){return Float.intBitsToFloat(Integer.parseUnsignedInt(v.getAsString(),16));}
    static String pos(BlockPos p){return p.getX()+" "+p.getY()+" "+p.getZ();}
    static final class Data {JsonObject f;PrintWriter out;Entity entity;int calls;boolean swimming,water,sprint,passenger,eye;Object tracker;Field trackerHeight,trackerEyes;
        void query(String s){out.println(s);int n=calls++;if(n==f.get("fail").getAsInt())throw new Stop();if(n==f.get("mutate_at").getAsInt()){swimming=!swimming;water=!water;sprint=!sprint;passenger=!passenger;eye=!eye;try{trackerEyes.setBoolean(tracker,eye);trackerHeight.setDouble(tracker,water?1.0:0.0);position.set(entity,new BlockPos(31,32,33));}catch(Exception e){throw new AssertionError(e);}}}
        boolean swimming(){query("swimming");return swimming;}boolean water(){query("water");return water;}boolean sprint(){query("sprint");return sprint;}boolean passenger(){query("passenger");return passenger;}
        void set(boolean v){query("set "+v);swimming=v;}
    }
    static final class World extends net.minecraft.server.level.ServerLevel {Data d;FluidState fluid;World(){super(null,null,null,null,null,null,List.of(),false);}
        @Override public FluidState getFluidState(BlockPos p){d.query("fluid "+pos(p));return fluid;}
    }
    static final class Actor extends Marker {Data d;Actor(){super(null,null);}
        @Override public boolean isSwimming(){return d.swimming();}@Override public boolean isInWater(){return d.water();}@Override public boolean isSprinting(){return d.sprint();}@Override public boolean isPassenger(){return d.passenger();}
        @Override public boolean isUnderWater(){d.query("under");return super.isUnderWater();}@Override public void setSwimming(boolean v){d.set(v);}
    }
    static final class Human extends Player {Data d;Human(){super(null,null);}
        @Override public GameType gameMode(){return GameType.SURVIVAL;}
        @Override public boolean isSwimming(){return d.swimming();}@Override public boolean isInWater(){return d.water();}@Override public boolean isSprinting(){return d.sprint();}@Override public boolean isPassenger(){return d.passenger();}
        @Override public boolean isUnderWater(){d.query("under");return super.isUnderWater();}@Override public void setSwimming(boolean v){d.set(v);}
    }
    static Field field(Class<?> c,String name)throws Exception{var f=c.getDeclaredField(name);f.setAccessible(true);return f;}
    public static void main(String[] args)throws Exception{
        net.minecraft.SharedConstants.tryDetectVersion();net.minecraft.server.Bootstrap.bootStrap();var u=Class.forName("sun.misc.Unsafe");var unsafe=field(u,"theUnsafe").get(null);var allocate=u.getMethod("allocateInstance",Class.class);position=field(Entity.class,"blockPosition");abilities=field(Player.class,"abilities");eyeHeight=field(Entity.class,"eyeHeight");interactionField=field(Entity.class,"fluidInteraction");var level=field(Entity.class,"level");var trackerMethod=EntityFluidInteraction.class.getDeclaredMethod("getOrCreateTrackerFor",Holder.class);trackerMethod.setAccessible(true);Fluid[] fluids={Fluids.EMPTY,Fluids.WATER,Fluids.WATER,Fluids.LAVA,Fluids.LAVA};int oldMask=-1;Path dir=Path.of(args[1]);
        try(var out=new PrintWriter(Files.newBufferedWriter(dir.resolve(args[0]+".txt")));var lines=Files.lines(dir.resolve("inputs.txt"))){for(var line:(Iterable<String>)lines::iterator){var f=JsonParser.parseString(line).getAsJsonObject();int mask=f.get("water_mask").getAsInt();if(oldMask!=mask){var members=new LinkedHashSet<Holder<Fluid>>();for(int i=0;i<5;i++)if((mask&(1<<i))!=0)members.add(fluids[i].builtInRegistryHolder());BuiltInRegistries.FLUID.prepareTagReload(new TagLoader.LoadResult<>(Registries.FLUID,Map.of(FluidTags.SWIMMABLE,new ArrayList<>(members)))).apply();oldMask=mask;}
            var d=new Data();d.f=f;d.out=out;d.swimming=f.get("swimming").getAsBoolean();d.water=f.get("water").getAsBoolean();d.sprint=f.get("sprint").getAsBoolean();d.passenger=f.get("passenger").getAsBoolean();d.eye=f.get("eye").getAsBoolean();if(f.get("player").getAsBoolean()){var h=(Human)allocate.invoke(unsafe,Human.class);h.d=d;var a=new Abilities();a.flying=f.get("flying").getAsBoolean();abilities.set(h,a);d.entity=h;}else{var a=(Actor)allocate.invoke(unsafe,Actor.class);a.d=d;d.entity=a;}
            var w=(World)allocate.invoke(unsafe,World.class);w.d=d;w.fluid=fluids[f.get("fluid").getAsInt()].defaultFluidState();level.set(d.entity,w);position.set(d.entity,new BlockPos(17,-64,-33));eyeHeight.setFloat(d.entity,single(f.get("eye_height")));var interaction=new EntityFluidInteraction();d.tracker=trackerMethod.invoke(interaction,Fluids.WATER.builtInRegistryHolder());d.trackerHeight=field(d.tracker.getClass(),"height");d.trackerEyes=field(d.tracker.getClass(),"eyesInside");d.trackerHeight.setDouble(d.tracker,d.water?1.0:0.0);d.trackerEyes.setBoolean(d.tracker,d.eye);interactionField.set(d.entity,interaction);
            try{switch(f.get("mode").getAsString()){case "update":d.entity.updateSwimming();out.println("result ok");break;case "under":out.println("result "+d.entity.isUnderWater());break;case "shallow":out.println("result "+d.entity.isInShallowWater());break;case "threshold":out.printf("threshold %016x%n",Double.doubleToLongBits(d.entity.getFluidJumpThreshold()));break;default:throw new AssertionError();}}catch(Stop e){out.println("error");}
            out.println("final "+d.swimming+" "+d.trackerEyes.getBoolean(d.tracker)+" "+pos((BlockPos)position.get(d.entity)));out.println("queries "+d.calls);
        }}
    }
}
