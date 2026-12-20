package dev.horizonlab.parity;
import com.google.gson.*;
import com.mojang.serialization.*;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.lang.reflect.*;
import java.util.*;
import net.minecraft.core.*;
import net.minecraft.core.registries.*;
import net.minecraft.resources.*;
import net.minecraft.tags.BlockTags;
import net.minecraft.world.level.*;
import net.minecraft.world.level.biome.*;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.state.*;
import net.minecraft.world.level.block.state.properties.IntegerProperty;
import net.minecraft.world.level.chunk.*;
import net.minecraft.world.level.chunk.status.ChunkStatus;
import net.minecraft.world.level.levelgen.*;
import net.minecraft.world.level.levelgen.blending.Blender;
import net.minecraft.world.level.levelgen.densityfunction.*;
import net.minecraft.world.level.levelgen.material.MaterialRuleContext;
import net.minecraft.world.level.levelgen.material.rule.MaterialRule;
import net.minecraft.world.level.levelgen.material.rule.RuleEvaluator;
import net.minecraft.world.level.levelgen.synth.NormalNoise;
import net.minecraft.util.context.ContextMap;

/** Transport driving the 26.4 material primitives (NoiseChunk columns,
    MaterialRuleContext/RuleEvaluator, SurfaceExtensions, aquifer) through the
    fill, surface, top-material and carving stages in their dumped order.
    Vanilla 26.4 fused those stages inside ChunkTerrainBuilder.fillColumn and
    removed the separate MaterialSystem.buildSurface/topMaterial and
    NoiseBasedChunkGenerator.doFill/applyCarvingMask entry points; the column
    walks below transcribe that fused walk over chunk columns so each stage
    keeps its own dump and traces. */
public final class VanillaMaterialStageOracle {
    private static MappedRegistry<NormalNoise> noises;
    private static MappedRegistry<Biome> biomes;
    private static RegistryOps<JsonElement> ops;
    private static PalettedContainerFactory factory;
    private static Object field(String name) throws Exception {var f=VanillaMaterialConditionOracle.class.getDeclaredField(name);f.setAccessible(true);return f.get(null);}
    @SuppressWarnings("unchecked")
    private static void load(Path dir) throws Exception {
        noises=new MappedRegistry<>(Registries.NOISE,Lifecycle.stable());
        var data=JsonParser.parseString(Files.readString(dir.resolve("noises.json"))).getAsJsonObject();
        for(var e:data.entrySet())noises.register(ResourceKey.create(Registries.NOISE,Identifier.parse(e.getKey())),NormalNoise.DIRECT_CODEC.parse(JsonOps.INSTANCE,JsonParser.parseString(e.getValue().getAsString())).getOrThrow(),RegistrationInfo.BUILT_IN);noises.freeze();
        var field=VanillaMaterialConditionOracle.class.getDeclaredField("noises");field.setAccessible(true);field.set(null,noises);
        for(var name:new String[]{"loadBiomes","loadConditions","loadRules"}){var method=VanillaMaterialConditionOracle.class.getDeclaredMethod(name,Path.class);method.setAccessible(true);method.invoke(null,dir);}
        biomes=(MappedRegistry<Biome>)field("biomes");ops=(RegistryOps<JsonElement>)field("ops");
        VanillaHeightmapOracle.bindTags(JsonParser.parseString(Files.readString(dir.resolve("block_tags.json"))).getAsJsonObject());
        var ids=new IdMapper<Holder<Biome>>();for(var id:biomes.keySet())ids.add(biome(id.toString()));
        factory=new PalettedContainerFactory(Strategy.createForBlockStates(Block.BLOCK_STATE_REGISTRY),Blocks.AIR.defaultBlockState(),null,biome("minecraft:plains"),Strategy.createForNoiseBiomes(ids),null,Strategy.createForBiomes(ids),null);
        var carvers=new MappedRegistry<net.minecraft.world.level.levelgen.carver.WorldCarver>(Registries.CARVER,Lifecycle.stable());
        var carverJson=JsonParser.parseString(Files.readString(dir.resolve("carvers.json"))).getAsJsonObject();
        for(var e:carverJson.entrySet())carvers.register(ResourceKey.create(Registries.CARVER,Identifier.parse(e.getKey())),net.minecraft.world.level.levelgen.carver.WorldCarver.DIRECT_CODEC.parse(JsonOps.INSTANCE,JsonParser.parseString(e.getValue().getAsString())).getOrThrow(),RegistrationInfo.BUILT_IN);carvers.freeze();
        var carverOps=RegistryOps.create(JsonOps.INSTANCE,new net.minecraft.core.HolderGetter.Provider(){public <T> Optional<HolderGetter<T>> lookup(ResourceKey<? extends Registry<? extends T>> key){if(key.equals(Registries.CARVER))return (Optional<HolderGetter<T>>)(Optional<?>)Optional.of(carvers);return Optional.empty();}});
        var generationField=Biome.class.getDeclaredField("generationSettings");generationField.setAccessible(true);var biomeJson=JsonParser.parseString(Files.readString(dir.resolve("biomes.json"))).getAsJsonObject();
        for(var e:biomeJson.entrySet()) {
            var config=new JsonObject();config.add("carvers",JsonParser.parseString(e.getValue().getAsString()).getAsJsonObject().get("carvers"));config.add("features",new JsonArray());
            generationField.set(biome(e.getKey()).value(),BiomeGenerationSettings.CODEC.codec().parse(carverOps,config).getOrThrow());
        }
    }
    @SuppressWarnings("unchecked")
    private static RegistryOps<JsonElement> biomeOps() {
        var presets=new MappedRegistry<MultiNoiseBiomeSourceParameterList>(Registries.MULTI_NOISE_BIOME_SOURCE_PARAMETER_LIST,Lifecycle.stable());
        for(var preset:List.of(MultiNoiseBiomeSourceParameterList.Preset.OVERWORLD,MultiNoiseBiomeSourceParameterList.Preset.NETHER))presets.register(ResourceKey.create(Registries.MULTI_NOISE_BIOME_SOURCE_PARAMETER_LIST,preset.id()),new MultiNoiseBiomeSourceParameterList(preset,biomes),RegistrationInfo.BUILT_IN);presets.freeze();
        return RegistryOps.create(JsonOps.INSTANCE,new net.minecraft.core.HolderGetter.Provider(){public <T> Optional<HolderGetter<T>> lookup(ResourceKey<? extends Registry<? extends T>> key){
            if(key.equals(Registries.BIOME))return (Optional<HolderGetter<T>>)(Optional<?>)Optional.of(biomes);
            if(key.equals(Registries.MULTI_NOISE_BIOME_SOURCE_PARAMETER_LIST))return (Optional<HolderGetter<T>>)(Optional<?>)Optional.of(presets);return Optional.empty();}});
    }
    private static Holder<Biome> biome(String name){return biomes.getOrThrow(ResourceKey.create(Registries.BIOME,Identifier.parse(name)));}
    private static void export(Path path) throws Exception {
        var method=VanillaHeightmapOracle.class.getDeclaredMethod("facts");method.setAccessible(true);var facts=(JsonObject)method.invoke(null);
        var integers=new JsonArray();for(var id:new TreeSet<>(BuiltInRegistries.BLOCK.keySet()))for(var p:BuiltInRegistries.BLOCK.getValue(id).getStateDefinition().getProperties())if(p instanceof IntegerProperty){var a=new JsonArray();a.add(id.toString());a.add(p.getName());integers.add(a);}
        facts.add("integers",integers);Files.writeString(path,facts.toString(),StandardCharsets.UTF_8);
    }
    private static Holder<Biome> noiseBiome(ProtoChunk chunk,int x,int y,int z){
        return chunk.getNoiseBiomeChunk().getNoiseBiome(x,y,z);
    }
    private static final java.util.Set<ChunkAccess> PRIMED_HEIGHTMAPS=java.util.Collections.newSetFromMap(new java.util.IdentityHashMap<>());
    private static int firstAvailable(ProtoChunk chunk,int lx,int lz){
        // 26.4 ChunkAccess creates an (unprimed) heightmap instance eagerly
        // and hasPrimedHeightmap only reports its presence, so prime once
        // per chunk here; later writes go through setBlockState, which
        // maintains the primed heightmap.
        if(PRIMED_HEIGHTMAPS.add(chunk))Heightmap.primeHeightmaps(chunk,EnumSet.of(Heightmap.Types.WORLD_SURFACE_WG));
        return chunk.getHeightmap(Heightmap.Types.WORLD_SURFACE_WG).getFirstAvailable(lx,lz);
    }
    private static final int KIND_AIR=0,KIND_FLUID=1,KIND_SOLID=2;
    private static int kind(BlockState state){return state.isAir()?KIND_AIR:(!state.getFluidState().isEmpty()?KIND_FLUID:KIND_SOLID);}
    private static int kindAt(ProtoChunk chunk,int x,int y,int z){
        if(y<chunk.getMinY()||y>=chunk.getMinY()+chunk.getHeight())return KIND_AIR;
        return kind(chunk.getBlockState(new BlockPos(x,y,z)));
    }
    private static void writeBlock(ProtoChunk chunk,int x,int y,int z,BlockState state){
        var pos=new BlockPos(x,y,z);
        if(chunk.getBlockState(pos)!=state)chunk.setBlockState(pos,state);
        if(!state.getFluidState().isEmpty())chunk.markPosForPostProcessing(pos);
    }
    private static void fillFromNoise(NoiseChunk noise,ProtoChunk chunk,BlockState defaultBlock){
        var volume=noise.volume();
        // 26.4 ChunkTerrainBuilder.fillChunk visits columns X-outermost.
        for(int lx=0;lx<volume.sizeX();lx++)for(int lz=0;lz<volume.sizeZ();lz++){
            var column=noise.prepareColumn(lx,lz);
            int x=volume.blockX(lx),z=volume.blockZ(lz);
            for(int i=column.topIndexY();i>=0;i--){
                var state=column.getBlockForIndex(i);
                if(state==NoiseColumn.AIR)continue;
                var pos=new BlockPos(x,column.blockY(i),z);
                if(state==NoiseColumn.SOLID)chunk.setBlockState(pos,defaultBlock);
                else {chunk.setBlockState(pos,state);if(column.scheduleFluidUpdateForIndex(i))chunk.markPosForPostProcessing(pos);}
            }
        }
    }
    private static void badlandsExtension(ProtoChunk chunk,int x,int z,int originalTop,BlockState defaultBlock,int writeMin,int writeMax,RandomState random){
        int min=chunk.getMinY(),max=min+chunk.getHeight()-1;
        var column=new NoiseColumn(min,chunk.getHeight());
        for(int y=min;y<=max;y++){
            var state=chunk.getBlockState(new BlockPos(x,y,z));
            int k=kind(state);
            if(k==KIND_FLUID)column.setFluid(y,state);
            else if(k==KIND_SOLID)column.setSolid(y);
        }
        boolean[] wasEmpty=new boolean[chunk.getHeight()];
        for(int y=min;y<=max;y++)wasEmpty[y-min]=column.isEmpty(y);
        random.materialSystem().surfaceExtensions().extendErodedBadlands(column,x,z);
        for(int y=Math.max(writeMin,min);y<=Math.min(writeMax,max);y++)if(wasEmpty[y-min]&&!column.isEmpty(y))writeBlock(chunk,x,y,z,defaultBlock);
    }
    private static void frozenExtension(ProtoChunk chunk,int x,int z,int surface,int minimum,int writeMin,int writeMax,Holder<Biome> biome,RandomState random){
        int min=chunk.getMinY(),max=min+chunk.getHeight()-1;
        BlockColumn column=new BlockColumn(){
            public BlockState getBlock(int y){if(y<min||y>max)return Blocks.AIR.defaultBlockState();return chunk.getBlockState(new BlockPos(x,y,z));}
            public void setBlock(int y,BlockState state){if(y<writeMin||y>writeMax)return;writeBlock(chunk,x,y,z,state);}
        };
        random.materialSystem().surfaceExtensions().extendFrozenOcean(minimum,biome.value(),column,x,z,surface);
    }
    private static void buildSurface(ProtoChunk chunk,NoiseChunk noise,MaterialRule rule,BiomeManager manager,RandomState random,Set<Holder<Biome>> possible,BlockState defaultBlock,int writeMin,int writeMax){
        var context=new MaterialRuleContext(random.materialSystem(),random,noise.volumeWithBlocks(),noise.cachingSamplers(),manager,possible);
        RuleEvaluator evaluator=rule.compile(context);
        int min=chunk.getMinY();
        int cx=chunk.getPos().x()<<4,cz=chunk.getPos().z()<<4;
        int[][] tops=new int[16][16];
        for(int lx=0;lx<16;lx++)for(int lz=0;lz<16;lz++)tops[lx][lz]=firstAvailable(chunk,lx,lz);
        for(int lx=0;lx<16;lx++)for(int lz=0;lz<16;lz++){
            int x=cx+lx,z=cz+lz;
            int originalTop=tops[lx][lz];
            Holder<Biome> biomeHolder=manager.getBiome(new BlockPos(x,originalTop,z));
            if(biomeHolder.is(Biomes.ERODED_BADLANDS)){
                badlandsExtension(chunk,x,z,originalTop,defaultBlock,writeMin,writeMax,random);
                tops[lx][lz]=firstAvailable(chunk,lx,lz);
            }
            int top=tops[lx][lz];
            int gx=tops[Math.min(lx+1,15)][lz]-tops[Math.max(lx-1,0)][lz];
            int gz=tops[lx][Math.min(lz+1,15)]-tops[lx][Math.max(lz-1,0)];
            context.updateXZ(x,z,gx,gz);
            int above=0,water=Integer.MIN_VALUE,bottom=Integer.MAX_VALUE;
            int topWatch=top-1;boolean wroteTop=false;
            for(int y=top;y>=min;y--){
                int k=kindAt(chunk,x,y,z);
                if(k==KIND_AIR){above=0;water=Integer.MIN_VALUE;}
                else if(k==KIND_FLUID){if(water==Integer.MIN_VALUE)water=y+1;}
                else {
                    if(bottom>=y){
                        bottom=-32512;
                        for(int below=y-1;below>=min-1;below--){
                            if(kindAt(chunk,x,below,z)!=KIND_SOLID){bottom=below+1;break;}
                        }
                    }
                    above++;
                    if(y>=writeMin&&y<=writeMax){
                        context.updateY(above,y-bottom+1,water,y);
                        var result=evaluator.tryApply(x,y,z);
                        if(result!=null){
                            var pos=new BlockPos(x,y,z);
                            if(chunk.getBlockState(pos)!=result){
                                if(y>=topWatch)wroteTop=true;
                                chunk.setBlockState(pos,result);
                            }
                            if(!result.getFluidState().isEmpty())chunk.markPosForPostProcessing(pos);
                        }
                    }
                }
            }
            boolean refresh=wroteTop;
            if(biomeHolder!=null&&(biomeHolder.is(Biomes.FROZEN_OCEAN)||biomeHolder.is(Biomes.DEEP_FROZEN_OCEAN))){
                int minimum=context.getMinSurfaceLevel();
                frozenExtension(chunk,x,z,originalTop,minimum,writeMin,writeMax,biomeHolder,random);
                refresh=true;
            }
            if(refresh)tops[lx][lz]=firstAvailable(chunk,lx,lz);
        }
    }
    private static void topMaterial(ProtoChunk chunk,NoiseChunk noise,MaterialRule rule,BiomeManager manager,RandomState random,BlockPos pos,boolean submerged,PrintWriter out){
        var context=new MaterialRuleContext(random.materialSystem(),random,new DensityVolume(1,1,1,pos.getX(),pos.getY(),pos.getZ()),noise.cachingSamplers(),manager,null);
        var evaluator=rule.compile(context);
        int lx=pos.getX()&15,lz=pos.getZ()&15;
        int gx=firstAvailable(chunk,Math.min(lx+1,15),lz)-firstAvailable(chunk,Math.max(lx-1,0),lz);
        int gz=firstAvailable(chunk,lx,Math.min(lz+1,15))-firstAvailable(chunk,lx,Math.max(lz-1,0));
        context.updateXZ(pos.getX(),pos.getZ(),gx,gz);
        context.updateY(1,1,submerged?pos.getY()+1:Integer.MIN_VALUE,pos.getY());
        var result=evaluator.tryApply(pos.getX(),pos.getY(),pos.getZ());
        out.println("top "+(result==null?"none":Integer.toString(Block.getId(result))));
    }
    private static void applyCarving(ProtoChunk chunk,CarvingMask mask,MaterialRule rule,RandomState random,NoiseChunk noise,BiomeManager manager,int mode,PrintWriter out){
        if(mask.isEmpty())return;
        var context=new MaterialRuleContext(random.materialSystem(),random,noise.volume(),noise.cachingSamplers(),manager,null);
        var evaluator=rule.compile(context);
        var aquifer=noise.aquifer();
        int cx=chunk.getPos().x()<<4,cz=chunk.getPos().z()<<4;
        for(int x=0;x<16;x++)for(int z=0;z<16;z++){
            var column=mask.getColumn(x,z);
            int y=mask.minY();
            while(y<=mask.maxY()){
                if(!column.isCarved(y)){y++;continue;}
                int lo=y;while(y<=mask.maxY()&&column.isCarved(y))y++;
                int hi=y-1;
                boolean foundSurface=false;
                for(int yy=hi;yy>=lo;yy--){
                    boolean keep;
                    if(mode==0)keep=true;
                    else {keep=mode==1&&Math.floorMod(x*31+yy*7+z*17,5)!=0;out.println("filter "+x+" "+yy+" "+z+" "+keep);}
                    if(!keep)continue;
                    var pos=new BlockPos(cx+x,yy,cz+z);
                    var state=chunk.getBlockState(pos);
                    if(state.is(BlockTags.UNCARVABLE))continue;
                    foundSurface|=state.is(Blocks.GRASS_BLOCK)||state.is(Blocks.MYCELIUM);
                    var substance=aquifer.computeSubstance(cx+x,yy,cz+z,0.0);
                    if(substance==null)continue;
                    chunk.setBlockState(pos,substance);
                    if(aquifer.shouldScheduleFluidUpdate()&&!substance.getFluidState().isEmpty())chunk.markPosForPostProcessing(pos);
                    if(foundSurface){
                        int below=yy-1;
                        var belowPos=new BlockPos(cx+x,below,cz+z);
                        if(chunk.getBlockState(belowPos).is(Blocks.DIRT)){
                            boolean submerged=!substance.getFluidState().isEmpty();
                            int gx=firstAvailable(chunk,Math.min(x+1,15),z)-firstAvailable(chunk,Math.max(x-1,0),z);
                            int gz=firstAvailable(chunk,x,Math.min(z+1,15))-firstAvailable(chunk,x,Math.max(z-1,0));
                            context.updateXZ(cx+x,cz+z,gx,gz);
                            context.updateY(1,1,submerged?below+1:Integer.MIN_VALUE,below);
                            var replacement=evaluator.tryApply(cx+x,below,cz+z);
                            if(replacement!=null){
                                chunk.setBlockState(belowPos,replacement);
                                if(!replacement.getFluidState().isEmpty())chunk.markPosForPostProcessing(belowPos);
                            }
                        }
                    }
                }
            }
        }
    }
    private static void fixture(JsonObject f,PrintWriter out) throws Exception {
        int cx=f.get("cx").getAsInt(),cz=f.get("cz").getAsInt(),min=f.get("min").getAsInt(),height=f.get("height").getAsInt(),sea=f.get("sea").getAsInt();
        long seed=f.get("seed").getAsLong();boolean legacy=f.get("legacy").getAsBoolean();
        var rule=MaterialRule.CODEC.parse(ops,new JsonPrimitive(f.get("rule").getAsString())).getOrThrow();
        var routerJson=new JsonObject();for(var name:new String[]{"chunk_surface_level","continents","depth","erosion","final_density","ridges","temperature","vegetation"})routerJson.addProperty(name,0);routerJson.add("chunk_surface_level",f.get("preliminary"));
        if(f.has("router"))routerJson=f.getAsJsonObject("router");
        var router=NoiseRouter.CODEC.parse(ops,routerJson).getOrThrow();var defaultBlock=Block.stateById(f.get("default").getAsInt());
        Optional<Aquifer.Config> aquifers=f.has("aquifers")&&!f.get("aquifers").isJsonNull()?Optional.of(Aquifer.Config.CODEC.parse(ops,f.get("aquifers")).getOrThrow()):Optional.empty();
        var fluid=f.has("fluid")?Block.stateById(f.get("fluid").getAsInt()):Blocks.WATER.defaultBlockState();
        var settings=new NoiseGeneratorSettings(NoiseSettings.create(f.get("noise_min").getAsInt(),f.get("noise_height").getAsInt()),fluid,router,Holder.direct(rule),List.of(),sea,false,aquifers,legacy,NoiseGeneratorSettings.DebugFunctions.EMPTY);
        var random=new RandomState(noises,seed,legacy,router,new VerticalAnchor.Context(min,height,sea));
        var bounds=LevelHeightAccessor.create(f.get("write_min").getAsInt(),f.get("write_max").getAsInt()-f.get("write_min").getAsInt()+1);
        var chunk=new ProtoChunk(new ChunkPos(cx,cz),UpgradeData.EMPTY,LevelHeightAccessor.create(min,height),factory,null){@Override public LevelHeightAccessor getHeightAccessorForGeneration(){return bounds;}};
        chunk.setPersistedStatus(ChunkStatus.BIOMES);
        for(var value:f.getAsJsonArray("initial")){var a=value.getAsJsonArray();int x=a.get(0).getAsInt(),z=a.get(2).getAsInt();for(int y=a.get(1).getAsInt();y<=a.get(3).getAsInt();y++)chunk.getSection(chunk.getSectionIndex(y)).setBlockState(x&15,y&15,z&15,Block.stateById(a.get(4).getAsInt()),false);}
        if(f.get("prime").getAsBoolean())Heightmap.primeHeightmaps(chunk,EnumSet.of(Heightmap.Types.WORLD_SURFACE_WG,Heightmap.Types.OCEAN_FLOOR_WG));
        var neighborhood=new HashMap<Long,ProtoChunk>();
        BiomeSource source=null;
        if(f.has("biome_source")) {
            source=BiomeSource.CODEC.parse(biomeOps(),f.get("biome_source_json")).getOrThrow();
            var generator=new NoiseBasedChunkGenerator(source,Holder.direct(settings));
            var create=ChunkGenerator.class.getDeclaredMethod("doCreateNoiseBiomes",Blender.class,RandomState.class,ProtoChunk.class,PalettedContainerFactory.class);create.setAccessible(true);
            for(int dx=-1;dx<=1;dx++)for(int dz=-1;dz<=1;dz++) {
                int x=cx+dx,z=cz+dz;var neighbor=dx==0&&dz==0?chunk:new ProtoChunk(new ChunkPos(x,z),UpgradeData.EMPTY,LevelHeightAccessor.create(min,height),factory,null);
                neighbor.setPersistedStatus(ChunkStatus.BIOMES);create.invoke(generator,Blender.empty(),random,neighbor,factory);
                out.println("biomechunk "+x+" "+z);
                for(int section=0;section<height/16;section++){var data=neighbor.getNoiseBiomeChunk().getSection((min>>4)+section);for(int y=0;y<4;y++)for(int lz=0;lz<4;lz++)for(int lx=0;lx<4;lx++)out.println("stored "+biomes.getKey(data.get(lx,y,lz).value()));}
                neighborhood.put(ChunkPos.pack(x,z),neighbor);
            }
        }
        var names=f.getAsJsonArray("biome_choices");boolean zoom=f.has("biome_zoom")&&f.get("biome_zoom").getAsBoolean();
        NoiseBiomeResolver noiseResolver=(x,y,z)->{
            Holder<Biome> value;
            if(!neighborhood.isEmpty())value=noiseBiome(neighborhood.get(ChunkPos.pack(x>>2,z>>2)),x,y,z);
            else {int hash=x*31+y*7+z*17;value=biome(names.get(Math.floorMod(hash,names.size())).getAsString());}
            out.println("quart "+x+" "+y+" "+z+" "+biomes.getKey(value.value()));return value;
        };
        var manager=new BiomeManager(noiseResolver,BiomeManager.obfuscateSeed(seed)) {
            @Override public Holder<Biome> getBiome(int x,int y,int z) {
                Holder<Biome> value;
                if(zoom)value=super.getBiome(x,y,z);
                else {int hash=x*31+y*7+z*17;value=biome(names.get(Math.floorMod(hash,names.size())).getAsString());}
                out.println("biome "+x+" "+y+" "+z+" "+biomes.getKey(value.value()));return value;
            }
        };
        Set<Holder<Biome>> possible=null;if(!f.get("possible").isJsonNull()){possible=new HashSet<>();for(var name:f.getAsJsonArray("possible"))possible.add(biome(name.getAsString()));}
        int writeMin=f.get("write_min").getAsInt(),writeMax=f.get("write_max").getAsInt();
        var volume=new DensityVolume(16,f.get("noise_height").getAsInt(),16,cx<<4,f.get("noise_min").getAsInt(),cz<<4);
        var pickerMethod=NoiseBasedChunkGenerator.class.getDeclaredMethod("createFluidPicker",NoiseGeneratorSettings.class);pickerMethod.setAccessible(true);
        var picker=(Aquifer.FluidPicker)pickerMethod.invoke(null,settings);
        try(var noise=new NoiseChunk(random,volume,ContextMap.EMPTY,router.finalDensity(),aquifers.orElse(null),picker)) {
            if(f.has("router")) {
                fillFromNoise(noise,chunk,defaultBlock);
                out.println("terrain "+noise.aquifer().shouldScheduleFluidUpdate());dump(chunk,height,out);
            }
            for(int repeat=0;repeat<f.get("repeats").getAsInt();repeat++) {
                try{buildSurface(chunk,noise,rule,manager,random,possible,defaultBlock,writeMin,writeMax);out.println("surface "+repeat+" ok");}catch(RuntimeException error){out.println("surface "+repeat+" error");error.printStackTrace();}
                dump(chunk,height,out);
            }
            for(var query:f.getAsJsonArray("top_queries")) {
                var q=query.getAsJsonArray();var pos=new BlockPos(q.get(0).getAsInt(),q.get(1).getAsInt(),q.get(2).getAsInt());
                try {
                    topMaterial(chunk,noise,rule,manager,random,pos,q.get(3).getAsBoolean(),out);
                }catch(RuntimeException error){out.println("top error");error.printStackTrace();}
            }
            var delegate=noise.aquifer();var traced=new Aquifer() {
                public net.minecraft.world.level.block.state.BlockState computeSubstance(int x,int y,int z,double density) {
                    out.println("aquifer "+x+" "+y+" "+z+" "+Long.toHexString(Double.doubleToRawLongBits(density)));
                    var result=delegate.computeSubstance(x,y,z,density);out.println("substance "+(result==null?"none":Integer.toString(Block.getId(result))));return result;
                }
                public boolean shouldScheduleFluidUpdate(){boolean result=delegate.shouldScheduleFluidUpdate();out.println("fluid_schedule "+result);return result;}
            };
            var aquiferField=NoiseChunk.class.getDeclaredField("aquifer");aquiferField.setAccessible(true);aquiferField.set(noise,traced);
            if(source!=null) {
                var delegateSource=source;
                var sampler=settings.noiseRouter().createClimateSampler(noise.cachingSamplers());
                var delegateResolver=delegateSource.createResolver(sampler);
                NoiseBiomeResolver tracedResolver=(x,y,z)->{var value=delegateResolver.getNoiseBiome(x,y,z);out.println("rawquart "+x+" "+y+" "+z+" "+biomes.getKey(value.value()));return value;};
                var generator=new NoiseBasedChunkGenerator(delegateSource,Holder.direct(settings));
                var generate=NoiseBasedChunkGenerator.class.getDeclaredMethod("generateCarvingMask",ChunkAccess.class,Blender.class,RandomState.class,net.minecraft.server.level.WorldGenRegion.class,NoiseBiomeResolver.class,LevelHeightAccessor.class,VerticalAnchor.Context.class);generate.setAccessible(true);
                try {
                    var mask=(CarvingMask)generate.invoke(generator,chunk,Blender.empty(),random,null,tracedResolver,LevelHeightAccessor.create(min,height),random.verticalAnchors());
                    if(mask!=null)applyCarving(chunk,mask,rule,random,noise,manager,0,out);
                    out.println("generatedcarving ok");
                }
                catch(java.lang.reflect.InvocationTargetException|RuntimeException error){out.println("generatedcarving error");(error instanceof java.lang.reflect.InvocationTargetException ite?ite.getCause():error).printStackTrace();}
                dump(chunk,height,out);
            }
            var carving=f.getAsJsonObject("carving");
            for(var value:carving.getAsJsonArray("initial")) {var q=value.getAsJsonArray();chunk.setBlockState(new BlockPos(q.get(0).getAsInt(),q.get(1).getAsInt(),q.get(2).getAsInt()),Block.stateById(q.get(3).getAsInt()));}
            var mask=new CarvingMask(min+1,min+height-8);
            for(var value:carving.getAsJsonArray("spans")) {var q=value.getAsJsonArray();for(int y=q.get(2).getAsInt();y<=q.get(3).getAsInt();y++)mask.carve(q.get(0).getAsInt(),y,q.get(1).getAsInt());}
            for(var value:carving.getAsJsonArray("filters")) {
                int mode=value.getAsInt();
                try {applyCarving(chunk,mask,rule,random,noise,manager,mode,out);out.println("carving "+mode+" ok");}
                catch(RuntimeException error){out.println("carving "+mode+" error");error.printStackTrace();}
                dump(chunk,height,out);
            }
        }
    }
    private static void dump(ProtoChunk chunk,int height,PrintWriter out) {
                for(int section=0;section<height/16;section++){out.println("section "+section);var data=chunk.getSection(section);for(int y=0;y<16;y++)for(int z=0;z<16;z++){out.print("blocks");for(int x=0;x<16;x++)out.print(" "+Block.getId(data.getBlockState(x,y,z)));out.println();}}
                for(var type:new Heightmap.Types[]{Heightmap.Types.WORLD_SURFACE_WG,Heightmap.Types.OCEAN_FLOOR_WG}) {out.println("heightmap "+type);for(long word:chunk.getOrCreateHeightmapUnprimed(type).getRawData())out.println(Long.toUnsignedString(word,16));}
                var offsets=chunk.getPostProcessing();for(int section=0;section<offsets.length;section++){var list=offsets[section];out.println("post "+section+" "+(list==null?0:list.size()));if(list!=null)for(short value:list)out.println(Short.toUnsignedInt(value));}
    }
    public static void main(String[] args) throws Exception {
        net.minecraft.SharedConstants.tryDetectVersion();net.minecraft.server.Bootstrap.bootStrap();Path dir=Path.of(args[1]);if(args[0].equals("export")){export(dir);return;}load(dir);
        try(var out=new PrintWriter(Files.newBufferedWriter(dir.resolve(args[0]+".txt"),StandardCharsets.UTF_8))){for(var line:Files.readAllLines(dir.resolve("inputs.txt")))fixture(JsonParser.parseString(line).getAsJsonObject(),out);}
    }
}
