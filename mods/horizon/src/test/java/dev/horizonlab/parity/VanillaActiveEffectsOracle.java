package dev.horizonlab.parity;
import com.google.gson.*;import java.io.*;import java.lang.reflect.*;import java.nio.file.*;import java.util.*;
import net.minecraft.core.Holder;import net.minecraft.world.effect.*;import net.minecraft.world.entity.*;import net.minecraft.world.level.Level;import net.minecraft.server.level.ServerLevel;
/** Inherited LivingEntity effect storage with native instances and map copies. */
public final class VanillaActiveEffectsOracle {
 static Object unsafe;static Method allocate;static Field duration,amplifier,ambient,visible,icon,hidden,blend,factor,previous,removed,activeEffects;static Data active;
 static Field field(Class<?> c,String n)throws Exception{var f=c.getDeclaredField(n);f.setAccessible(true);return f;}
 static <T>T make(Class<T> c)throws Exception{return c.cast(allocate.invoke(unsafe,c));}
 static int n(JsonObject v,String k){return v.get(k).getAsInt();}
 static float fl(JsonObject v,String k){return Float.intBitsToFloat((int)v.get(k).getAsLong());}
 static long bits(float v){return Integer.toUnsignedLong(Float.floatToIntBits(v));}
 static final class Stop extends RuntimeException{}
 static final class Data {JsonObject f;PrintWriter out;List<Holder<MobEffect>> keys=new ArrayList<>();MobEffectInstance[] pool;IdentityHashMap<MobEffectInstance,Integer> ids=new IdentityHashMap<>();Actor actor;Entity other;EffectLevel[] levels;int calls;boolean changed;
  JsonObject config(){return f.getAsJsonObject(changed?"after":"initial");}
  Map<Holder<MobEffect>,MobEffectInstance> map(){return actor.getActiveEffectsMap();}
  int id(MobEffectInstance e){return ids.computeIfAbsent(e,k->ids.size());}
  int key(Holder<MobEffect> h){return keys.indexOf(h);}
  int source(Entity e){if(e==null)return -1;if(e==actor)return 0;if(e==other)return 1;throw new AssertionError();}
  void reset(){try{var c=config();removed.set(actor,c.get("removed").getAsBoolean()?Entity.RemovalReason.DISCARDED:null);for(int i=0;i<pool.length;i++){var v=c.getAsJsonArray("states").get(i).getAsJsonObject();var e=pool[i];duration.setInt(e,n(v,"duration"));amplifier.setInt(e,n(v,"amplifier"));ambient.setBoolean(e,v.get("ambient").getAsBoolean());visible.setBoolean(e,v.get("visible").getAsBoolean());icon.setBoolean(e,v.get("icon").getAsBoolean());factor.setFloat(blend.get(e),fl(v,"factor"));previous.setFloat(blend.get(e),fl(v,"previous"));}}catch(Exception e){throw new AssertionError(e);}}
  void all(){try{out.println("state "+calls+" "+changed);var roots=new ArrayList<MobEffectInstance>();var entries=new StringJoiner(",");for(var e:map().entrySet()){entries.add(key(e.getKey())+"="+id(e.getValue()));roots.add(e.getValue());}out.println("map "+entries);for(int i=0;i<pool.length;i++){out.println("pool "+i+" "+id(pool[i]));roots.add(pool[i]);}var seen=new IdentityHashMap<MobEffectInstance,Boolean>();for(int i=0;i<roots.size();i++){var e=roots.get(i);if(seen.put(e,true)!=null)continue;int id=id(e);var h=(MobEffectInstance)hidden.get(e);String hid="none";if(h!=null){roots.add(h);hid=Integer.toString(id(h));}var b=blend.get(e);out.println("node "+id+" "+key(e.getEffect())+" "+e.getDuration()+" "+e.getAmplifier()+" "+e.isAmbient()+" "+e.isVisible()+" "+e.showIcon()+" "+hid+" "+bits(factor.getFloat(b))+" "+bits(previous.getFloat(b)));}}catch(Exception e){throw new AssertionError(e);}}
  void raw(JsonObject op){int a=n(op,"a"),b=n(op,"b");switch(op.get("op").getAsString()){case "put"->map().put(keys.get(a),pool[b]);case "drop"->map().remove(keys.get(a));case "clear"->map().clear();case "copy"->pool[b]=new MobEffectInstance(pool[a]);case "alias"->pool[b]=pool[a];default->throw new AssertionError();}}
  void event(String name){out.println("event "+name);int i=calls++;all();if(i==n(f,"fail"))throw new Stop();if(i==n(f,"mutate")){changed=true;reset();for(var op:f.getAsJsonArray("mutations"))raw(op.getAsJsonObject());}}
 }
 static final class Effect extends MobEffect {int id,hash;Effect(int id,int hash){super(MobEffectCategory.BENEFICIAL,0);this.id=id;this.hash=hash;}@Override public int hashCode(){return hash;}
  @Override public void onEffectAdded(LivingEntity actor,int amp){if(actor!=active.actor)throw new AssertionError();active.event("effect-added "+id+" "+amp);}
  @Override public void onEffectStarted(LivingEntity actor,int amp){if(actor!=active.actor)throw new AssertionError();active.event("effect-started "+id+" "+amp);}
 }
 static final class Actor extends net.minecraft.world.entity.decoration.ArmorStand {Data d;Actor(){super(null,null);}
  @Override public boolean canBeAffected(MobEffectInstance e){d.event("eligible "+d.id(e));return d.config().get("allow").getAsBoolean();}
  @Override protected void onEffectAdded(MobEffectInstance e,Entity source){d.event("added "+d.id(e)+" "+d.source(source));}
  @Override protected void onEffectUpdated(MobEffectInstance e,boolean reapply,Entity source){d.event("updated "+d.id(e)+" "+reapply+" "+d.source(source));}
  @Override protected void onEffectsRemoved(Collection<MobEffectInstance> values){var ids=new StringJoiner(",");for(var e:values)ids.add(Integer.toString(d.id(e)));d.event("removed "+ids);}
  @Override public Level level(){d.event("level");return d.levels[n(d.config(),"level")];}
  @Override public MobEffectInstance getEffect(Holder<MobEffect> e){d.event("get "+d.key(e));return super.getEffect(e);}
 }
 static final class EffectLevel extends ServerLevel{Data d;int id;EffectLevel(){super(null,null,null,null,null,null,false,0L,List.of(),false);}@Override public boolean isClientSide(){d.event("client "+id);return d.config().get("client").getAsBoolean();}}
 public static void main(String[] args)throws Exception{net.minecraft.SharedConstants.tryDetectVersion();net.minecraft.server.Bootstrap.bootStrap();if(args[0].equals("stand")){stand(Path.of(args[1]));return;}var u=Class.forName("sun.misc.Unsafe");unsafe=field(u,"theUnsafe").get(null);allocate=u.getMethod("allocateInstance",Class.class);activeEffects=field(LivingEntity.class,"activeEffects");removed=field(Entity.class,"removalReason");duration=field(MobEffectInstance.class,"duration");amplifier=field(MobEffectInstance.class,"amplifier");ambient=field(MobEffectInstance.class,"ambient");visible=field(MobEffectInstance.class,"visible");icon=field(MobEffectInstance.class,"showIcon");hidden=field(MobEffectInstance.class,"hiddenEffect");blend=field(MobEffectInstance.class,"blendState");factor=field(blend.getType(),"factor");previous=field(blend.getType(),"factorPreviousFrame");Path dir=Path.of(args[1]);
 try(var out=new PrintWriter(Files.newBufferedWriter(dir.resolve(args[0]+".txt")));var enriched=new PrintWriter(Files.newBufferedWriter(dir.resolve("inputs-"+args[0]+".txt")));var lines=Files.lines(dir.resolve("inputs.txt"))){for(var line:(Iterable<String>)lines::iterator){var d=new Data();active=d;d.f=JsonParser.parseString(line).getAsJsonObject();d.out=out;var hashes=new JsonArray();var identities=new JsonArray();for(var hash:d.f.getAsJsonArray("hashes")){var h=Holder.<MobEffect>direct(new Effect(d.keys.size(),hash.getAsInt()));d.keys.add(h);hashes.add(h.hashCode());identities.add(System.identityHashCode(h));}d.f.add("hashes",hashes);d.f.add("identities",identities);enriched.println(d.f);d.actor=make(Actor.class);d.actor.d=d;d.other=make(net.minecraft.world.entity.decoration.ArmorStand.class);activeEffects.set(d.actor,new HashMap<Holder<MobEffect>,MobEffectInstance>());d.levels=new EffectLevel[2];for(int i=0;i<2;i++){d.levels[i]=make(EffectLevel.class);d.levels[i].d=d;d.levels[i].id=i;}var states=d.config().getAsJsonArray("states");d.pool=new MobEffectInstance[states.size()];for(int i=0;i<d.pool.length;i++){var v=states.get(i).getAsJsonObject();int h=n(v,"hidden");d.pool[i]=new MobEffectInstance(d.keys.get(n(v,"key")),n(v,"duration"),n(v,"amplifier"),v.get("ambient").getAsBoolean(),v.get("visible").getAsBoolean(),v.get("icon").getAsBoolean(),h<0?null:d.pool[h]);}d.reset();for(var op:d.f.getAsJsonArray("setup"))d.raw(op.getAsJsonObject());d.all();
 for(var value:d.f.getAsJsonArray("ops")){var op=value.getAsJsonObject();int a=n(op,"a"),b=n(op,"b"),source=n(op,"source");Entity src=source<0?null:source==0?d.actor:d.other;String result="ok";try{switch(op.get("op").getAsString()){
  case "add"->result=Boolean.toString(d.actor.addEffect(d.pool[a],src));case "force"->d.actor.forceAddEffect(d.pool[a],src);case "remove"->result=Boolean.toString(d.actor.removeEffect(d.keys.get(a)));case "remove-raw"->{var e=d.actor.removeEffectNoUpdate(d.keys.get(a));result=e==null?"none":Integer.toString(d.id(e));}case "all"->result=Boolean.toString(d.actor.removeAllEffects());case "has"->result=Boolean.toString(d.actor.hasEffect(d.keys.get(a)));case "get"->{var e=d.actor.getEffect(d.keys.get(a));result=e==null?"none":Integer.toString(d.id(e));}case "blend"->result=Long.toString(bits(d.actor.getEffectBlendFactor(d.keys.get(a),fl(op,"partial"))));case "put","drop","clear","copy","alias"->d.raw(op);default->throw new AssertionError();
 }}catch(Stop e){result="callback";}out.println("result "+result);d.all();}
 }}
 }
 // ---- Stand phase: a real ArmorStand (addEffect / tickEffects / save+load)
 // on a detached ServerLevel, as VanillaMobAttributeNbtOracle sets one up.
 static Method tickEffects;
 static final class StandLevel extends ServerLevel {
  StandLevel(){super(null,null,null,null,null,null,false,0L,List.of(),false);}
  net.minecraft.server.MinecraftServer fake;net.minecraft.core.RegistryAccess registries;
  @Override public net.minecraft.server.MinecraftServer getServer(){return fake;}
  @Override public net.minecraft.core.RegistryAccess registryAccess(){return registries;}
  @Override public net.minecraft.world.Difficulty getDifficulty(){return net.minecraft.world.Difficulty.NORMAL;}
  @Override public long getGameTime(){return 0L;}
  int next=1;@Override public int getNextEntityId(){return next++;}
  @Override public net.minecraft.world.flag.FeatureFlagSet enabledFeatures(){return net.minecraft.world.flag.FeatureFlags.REGISTRY.allFlags();}
 }
 static String idOf(Holder<MobEffect> h){return h.unwrapKey().map(k->k.identifier().toString()).orElse("?");}
 static String chain(MobEffectInstance e)throws Exception{
  String s=e.getDuration()+","+e.getAmplifier()+","+(e.isAmbient()?1:0)+","+(e.isVisible()?1:0)+","+(e.showIcon()?1:0);
  var h=(MobEffectInstance)hidden.get(e);return h==null?s:s+">"+chain(h);
 }
 static net.minecraft.nbt.CompoundTag saveTag(net.minecraft.world.entity.decoration.ArmorStand s,StandLevel level){
  var output=net.minecraft.world.level.storage.TagValueOutput.createWithContext(net.minecraft.util.ProblemReporter.DISCARDING,level.registryAccess());
  s.saveWithoutId(output);return output.buildResult();
 }
 static String savedChain(net.minecraft.nbt.CompoundTag c){
  boolean part=c.getBooleanOr("show_particles",true);
  String s=c.getIntOr("duration",0)+","+(c.getByteOr("amplifier",(byte)0)&0xff)+","+(c.getBooleanOr("ambient",false)?1:0)+","+(part?1:0)+","+(c.getBooleanOr("show_icon",part)?1:0);
  return c.keySet().contains("hidden_effect")?s+">"+savedChain(c.getCompoundOrEmpty("hidden_effect")):s;
 }
 static List<String> savedLines(net.minecraft.nbt.CompoundTag saved){
  var rows=new ArrayList<String>();
  for(var t:saved.getListOrEmpty("active_effects")){var c=(net.minecraft.nbt.CompoundTag)t;boolean part=c.getBooleanOr("show_particles",true);
   rows.add(c.getStringOr("id","?")+" "+c.getIntOr("duration",0)+" "+(c.getByteOr("amplifier",(byte)0)&0xff)+" "+(c.getBooleanOr("ambient",false)?1:0)+" "+(part?1:0)+" "+(c.getBooleanOr("show_icon",part)?1:0)+" "+(c.keySet().contains("hidden_effect")?savedChain(c.getCompoundOrEmpty("hidden_effect")):"-"));}
  Collections.sort(rows);return rows;
 }
 static void snap(PrintWriter out,net.minecraft.world.entity.decoration.ArmorStand s,StandLevel level,String label)throws Exception{
  out.println("case "+label);
  var rows=new TreeMap<String,String>();
  for(var en:s.getActiveEffectsMap().entrySet()){var e=en.getValue();var h=(MobEffectInstance)hidden.get(e);var id=idOf(en.getKey());
   rows.put(id,id+" "+e.getDuration()+" "+e.getAmplifier()+" "+(e.isAmbient()?1:0)+" "+(e.isVisible()?1:0)+" "+(e.showIcon()?1:0)+" "+(h==null?"-":chain(h)));}
  rows.values().forEach(r->out.println("live "+r));
  out.println("saved");
  savedLines(saveTag(s,level)).forEach(r->out.println("saved "+r));
 }
 static void add(PrintWriter out,net.minecraft.world.entity.decoration.ArmorStand s,Holder<MobEffect> h,int dur,int amp,boolean amb,boolean part){
  out.println("add "+idOf(h)+" "+s.addEffect(new MobEffectInstance(h,dur,amp,amb,part),null));
 }
 static void ticks(net.minecraft.world.entity.decoration.ArmorStand s,int n)throws Exception{for(int i=0;i<n;i++)tickEffects.invoke(s);}
 static net.minecraft.world.entity.decoration.ArmorStand makeStand(StandLevel level){
  return (net.minecraft.world.entity.decoration.ArmorStand)net.minecraft.world.entity.EntityTypes.ARMOR_STAND.create(level,net.minecraft.world.entity.EntitySpawnReason.LOAD);
 }
 static void stand(Path dir)throws Exception{
  hidden=field(MobEffectInstance.class,"hiddenEffect");
  tickEffects=LivingEntity.class.getDeclaredMethod("tickEffects");tickEffects.setAccessible(true);
  var u=Class.forName("sun.misc.Unsafe");var uf=u.getDeclaredField("theUnsafe");uf.setAccessible(true);
  Object unsafe=uf.get(null);Method allocate=u.getMethod("allocateInstance",Class.class);
  StandLevel level=(StandLevel)allocate.invoke(unsafe,StandLevel.class);
  Object server=allocate.invoke(unsafe,net.minecraft.server.dedicated.DedicatedServer.class);
  Object subs=allocate.invoke(unsafe,net.minecraft.util.debug.ServerDebugSubscribers.class);
  var sf=net.minecraft.server.MinecraftServer.class.getDeclaredField("debugSubscribers");sf.setAccessible(true);sf.set(server,subs);
  level.fake=(net.minecraft.server.MinecraftServer)server;
  var repo=net.minecraft.server.packs.repository.ServerPacksSource.createVanillaTrustedRepository();
  repo.reload();repo.setSelected(java.util.List.of("vanilla"));
  var resources=new net.minecraft.server.packs.resources.MultiPackResourceManager(net.minecraft.server.packs.PackType.SERVER_DATA,repo.openAllSelected());
  var layers=net.minecraft.server.RegistryLayer.createRegistryAccess();
  var staticTags=net.minecraft.tags.TagLoader.loadTagsForExistingRegistries(resources,layers.getLayer(net.minecraft.server.RegistryLayer.STATIC));
  var context=net.minecraft.tags.TagLoader.buildUpdatedLookups(layers.getAccessForLoading(net.minecraft.server.RegistryLayer.WORLD),staticTags);
  var world=net.minecraft.resources.RegistryDataLoader.load(resources,context,net.minecraft.resources.RegistryDataLoader.WORLD_REGISTRIES,Runnable::run).join();
  level.registries=world;
  var loadedReg=net.minecraft.server.ReloadableServerRegistries.reload(layers.replaceFrom(net.minecraft.server.RegistryLayer.WORLD,world),staticTags,resources,Runnable::run).join();
  var components=net.minecraft.core.registries.BuiltInRegistries.DATA_COMPONENT_INITIALIZERS.build(loadedReg.lookupWithUpdatedTags());
  staticTags.forEach(net.minecraft.core.Registry.PendingTags::apply);
  components.forEach(net.minecraft.core.component.DataComponentInitializers.PendingComponents::apply);
  var speed=net.minecraft.world.effect.MobEffects.SPEED;var unluck=net.minecraft.world.effect.MobEffects.UNLUCK;
  var glowing=net.minecraft.world.effect.MobEffects.GLOWING;var resistance=net.minecraft.world.effect.MobEffects.RESISTANCE;
  try(var out=new PrintWriter(Files.newBufferedWriter(dir.resolve("stand.txt")))){
   var stand=makeStand(level);
   add(out,stand,speed,200,1,false,true);snap(out,stand,level,"strong");
   add(out,stand,speed,600,0,true,false);snap(out,stand,level,"weaker-hidden");
   ticks(stand,10);snap(out,stand,level,"ticked-10");
   add(out,stand,unluck,-1,0,false,true);snap(out,stand,level,"infinite");
   ticks(stand,190);snap(out,stand,level,"promoted");
   var reloaded=makeStand(level);
   reloaded.load(net.minecraft.world.level.storage.TagValueInput.create(net.minecraft.util.ProblemReporter.DISCARDING,level.registryAccess(),saveTag(stand,level)));
   out.println("reload ok");stand=reloaded;snap(out,stand,level,"reloaded");
   ticks(stand,5);snap(out,stand,level,"reloaded-ticked");
   out.println("remove "+idOf(speed)+" "+stand.removeEffect(speed));snap(out,stand,level,"cleared-speed");
   out.println("clear "+stand.removeAllEffects());snap(out,stand,level,"cleared-all");
   add(out,stand,glowing,30,0,false,true);ticks(stand,30);snap(out,stand,level,"expired");
   add(out,stand,resistance,100,0,false,true);add(out,stand,resistance,50,2,false,true);snap(out,stand,level,"stronger-hidden");
   ticks(stand,50);snap(out,stand,level,"stronger-promoted");
   add(out,stand,resistance,80,0,true,false);snap(out,stand,level,"weaker-again");
   ticks(stand,50);snap(out,stand,level,"weaker-promoted");
   out.println("clear "+stand.removeAllEffects());snap(out,stand,level,"final-cleared");
  }
 }
}
