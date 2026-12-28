#!/usr/bin/env python3
"""Compare world ray clipping, interaction faces and fall-reset selection with vanilla."""
import argparse
import json
import os
from pathlib import Path
import platform
import subprocess
import random
import struct
try:
    from . import lab, test_rust_parity as base
except ImportError:
    import lab
    import test_rust_parity as base


def corpus():
    import itertools
    def bits(v):return struct.pack('>d',float(v)).hex()
    def shape(boxes):return [[bits(v) for v in b] for b in boxes]
    def state(**kw):
        f=dict(collider=[],outline=[],visual=[],interaction=[],fluid_shape=[],reset=False,gateway=False,end=False,nether=False,source=False,empty=True,water=False,amount=8);f.update(kw);return f
    full=shape([[0,0,0,1,1,1]])
    def row(s=None,**kw):
        f=dict(states=[state(),s or state(collider=full,outline=full,visual=full)],cells={'0 0 0':1},block_mode=0,fluid_mode=0,entity=False,player=False,server=False,delay=80,fail=-1,**{'from':list(map(bits,[-2,.5,.5])),'to':list(map(bits,[2,.5,.5]))});f.update(kw);return f
    shapes=[[],full,shape([[0,0,0,1,.5,1]]),shape([[.5,0,0,1,1,1]]),shape([[0,.25,0,1,.75,1]]),shape([[0,0,0,.25,1,1],[.75,0,0,1,1,1]]),shape([[-.5,-.5,-.5,1.5,1.5,1.5]]),shape([[0,0,0,0,0,0]])]
    rays=[([-2,.5,.5],[2,.5,.5]),([.5,2,.5],[.5,-2,.5]),([.5,.5,.5],[2,2,2]),([-1,-1,-1],[2,2,2]),([0,0,0],[0,0,0]),([-0.,0,0],[0,0,0]),([1,.5,.5],[0,.5,.5]),([.5,.5,.5],[.5+1e-8,.5,.5]),([.5,.5,.5],[.5+.001,.5,.5]),([2,2,2],[3,3,3])]
    for block,fluid,interaction,mode,fluid_mode in itertools.product(shapes,shapes,shapes[:5],range(3),range(4)):
        ray=rays[(mode+fluid_mode)%len(rays)]
        yield row(state(collider=block,outline=block,visual=block,interaction=interaction,fluid_shape=fluid,source=True,empty=False,water=True,amount=1+(mode+fluid_mode)%8),block_mode=mode,fluid_mode=fluid_mode,**{'from':list(map(bits,ray[0])),'to':list(map(bits,ray[1]))})
    for flags,entity,player,server,delay,fluid_mode in itertools.product(range(16),[False,True],[False,True],[False,True],[-1,0,1,80],range(4)):
        yield row(state(reset=bool(flags&1),gateway=bool(flags&2),end=bool(flags&4),nether=bool(flags&8),interaction=full,fluid_shape=full,source=True,empty=False,water=True),block_mode=3,fluid_mode=fluid_mode,entity=entity,player=player,server=server,delay=delay)
    for ray,mask,mode in itertools.product(rays,range(8),range(4)):
        yield row(state(collider=full,outline=shapes[2],visual=shapes[3],interaction=shapes[4],fluid_shape=full,source=bool(mask&1),empty=bool(mask&2),water=bool(mask&4)),fluid_mode=mode,**{'from':list(map(bits,ray[0])),'to':list(map(bits,ray[1]))})
    for mode,fluid_mode,fail in itertools.product(range(4),range(4),range(-1,42)):
        yield row(state(collider=full,outline=full,visual=full,interaction=full,fluid_shape=full,nether=True,source=True,empty=False,water=True),block_mode=mode,fluid_mode=fluid_mode,fail=fail,entity=True,player=True,server=True,delay=0)
    rng=random.Random(0x524159434c4950)
    for _ in range(7000):
        sh=[rng.choice(shapes) for _ in range(5)];p=[rng.choice([-2,-1,-0.,0.,.25,.5,1.,2.,3.]) for _ in range(3)];q=[rng.choice([-2,-1,-0.,0.,.25,.5,1.,2.,3.]) for _ in range(3)]
        yield row(state(collider=sh[0],outline=sh[1],visual=sh[2],interaction=sh[3],fluid_shape=sh[4],reset=bool(rng.randrange(2)),gateway=bool(rng.randrange(2)),end=bool(rng.randrange(2)),nether=bool(rng.randrange(2)),source=bool(rng.randrange(2)),empty=bool(rng.randrange(2)),water=bool(rng.randrange(2)),amount=rng.randrange(1,9)),block_mode=rng.randrange(4),fluid_mode=rng.randrange(4),entity=bool(rng.randrange(2)),player=bool(rng.randrange(2)),server=bool(rng.randrange(2)),delay=rng.choice([-1,0,1,80]),cells={rng.choice(['0 0 0','-1 -1 -1','1 1 1']):1 for _ in range(3)},fail=rng.randrange(-1,30),**{'from':list(map(bits,p)),'to':list(map(bits,q))})


def bucket_cases():
    """An empty bucket's `SOURCE_ONLY` outline ray among real blocks: (name, fresh, cells, eye, yaw, pitch), a cell
    being (x, y, z, block, waterlogged). `fresh` forgets the shapes `FlowingFluid.getShape` kept from the cases
    before it, so the rays of one group also check which height the first query left for the later ones."""
    bars,above,behind=(8,100,9),(8,101,9),(8,100,10)
    level=lambda height,x=8.2:((x,100+height,8.5),0.0,0.0)
    down=lambda x=8.2,z=9.2:((x,102.62,z),0.0,90.0)
    stone,wet=(*behind,'stone',False),(*bars,'iron_bars',True)
    over=(*above,'water',False)
    under=(8,99,9,'water',False)
    for block in ['iron_bars','oak_fence','cobblestone_wall']:
        soaked,dry=(*bars,block,True),(*bars,block,False)
        yield (f'{block}: gap',True,[soaked,stone],*level(.8,8.1))
        yield (f'{block}: solid part',True,[soaked,stone],*level(.8,8.5))
        yield (f'{block}: dry gap',True,[dry,stone],*level(.8,8.1))
        yield (f'{block}: dry solid part',True,[dry,stone],*level(.8,8.5))
        yield (f'{block}: gap from above',True,[soaked,under],*down(8.1,9.1))
        yield (f'{block}: solid part from above',True,[soaked,under],*down(8.5,9.5))
        yield (f'{block}: dry gap from above, water under it',True,[dry,under],*down(8.1,9.1))
    for name,cell in [('waterlogged bars',wet),('water',(*bars,'water',False)),('lava',(*bars,'lava',False))]:
        lid=(*above,'lava' if name=='lava' else 'water',False)
        yield (f'{name}, open first: in it',True,[cell,stone],*level(.8))
        yield (f'{name}, open first: over the surface',False,[cell,stone],*level(.95))
        yield (f'{name}, open first: then more above',False,[cell,stone,lid],*level(.95))
        yield (f'{name}, covered first: near the top',True,[cell,stone,lid],*level(.95))
        yield (f'{name}, covered first: then open',False,[cell,stone],*level(.95))
        yield (f'{name}, covered first: from above',False,[cell],*down())
    yield ('water shares its shape: open water first',True,[(*bars,'water',False),stone],*level(.8))
    yield ('water shares its shape: then covered bars',False,[wet,stone,over],*level(.95))
    yield ('eyes in the gap',True,[wet],(8.2,100.5,9.2),0.0,0.0)
    yield ('eyes in the bars\' cell, over the water, looking down',True,[wet],(8.2,100.95,9.2),0.0,90.0)
    yield ('eyes in the bars\' cell, over the water, looking ahead',False,[wet,stone],(8.2,100.95,9.2),0.0,0.0)
    yield ('slab: over its top',True,[(*bars,'oak_slab',True),stone],*level(.7))
    yield ('slab: its side',True,[(*bars,'oak_slab',True),stone],*level(.3))
    yield ('leaves',True,[(*bars,'oak_leaves',True),stone],*level(.8))
    rng=random.Random(0x4255434b4554)
    for case in range(400):
        cells=[(x,y,9+z,rng.choice(['iron_bars','oak_fence','cobblestone_wall','oak_slab']),rng.random()<.6) if rng.random()<.6 else (x,y,9+z,rng.choice(['water','stone','air']),False) for x in [8] for y in [99,100,101] for z in range(3)]
        yield (f'random {case}',rng.random()<.5,cells,(8+rng.uniform(.05,.95),101+rng.uniform(-.9,1.6),7+rng.uniform(.05,.95)),rng.uniform(-20,20),rng.uniform(-10,60))


def main():
    parser=argparse.ArgumentParser(description=__doc__);parser.add_argument('--prepare',action='store_true');args=parser.parse_args()
    build=lab.LOCAL/'rust-world-ray-parity';build.mkdir(parents=True,exist_ok=True)
    report_path=build/'report.json';report_path.unlink(missing_ok=True)
    if args.prepare:lab.prepare()
    lock,jars,libraries=base.verify_artifacts()
    oracle=lab.ROOT/'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaWorldRayOracle.java'
    sources=[oracle,Path(__file__),lab.ROOT/'tools/test_rust_parity.py',lab.ROOT/'tools/lab.py',lab.ROOT/'Cargo.toml',lab.ROOT/'Cargo.lock',lab.ROOT/'crates/horizon-core/Cargo.toml',lab.ROOT/'crates/horizon-world/Cargo.toml',*sorted((lab.ROOT/'crates/horizon-core/src').rglob('*.rs')),*sorted((lab.ROOT/'crates/horizon-world/src').rglob('*.rs')),lab.ROOT/'crates/horizon-world/examples/probe/world_ray_fixture.rs',lab.ROOT/'crates/horizon-client/src/motion/fluids.rs',lab.ROOT/'crates/horizon-client/src/game/modding/native_entity_motion.rs',lab.ROOT/'crates/horizon-client/src/game.rs',lab.ROOT/'crates/horizon-client/src/game/items/buckets.rs',lab.ROOT/'crates/horizon-client/src/game/items/tests/waterlogged_gap_tests.rs']
    tested_sources=base.source_hashes(sources)
    classes=build/'classes';classes.mkdir(exist_ok=True)
    def run(command,name):
        with (build/(name+'.log')).open('w',encoding='utf-8') as log:base.run(list(map(str,command)),stdout=log,stderr=subprocess.STDOUT)
    dependency_path=os.pathsep.join(map(str,libraries))
    run(['javac','--release',lock['minecraft']['java_major'],'-proc:none','-sourcepath',str(lab.ROOT/'mods/horizon/src/test/java'),'-cp',str(jars['server'])+os.pathsep+dependency_path,'-d',classes,oracle],'compile-java')
    def java(side,mode,path):
        run(['java','-Xmx512M','-cp',os.pathsep.join([str(classes),str(jars[side]),dependency_path]),'dev.horizonlab.parity.VanillaWorldRayOracle',mode,path],side+'-'+mode)
    fixtures=list(corpus());inputs=build/'inputs.txt';inputs.write_text(''.join(json.dumps(value,separators=(',',':'))+'\n' for value in fixtures),encoding='utf-8')
    bucket_inputs=build/'bucket-inputs.txt';bucket_inputs.write_text(''.join(json.dumps(dict(zip(['name','fresh','cells','eye','yaw','pitch'],case)),separators=(',',':'))+'\n' for case in bucket_cases()),encoding='utf-8')
    fixture_paths=[inputs,bucket_inputs];tested_fixtures=base.source_hashes(fixture_paths)
    run(['cargo','build','--profile','fast','-p','horizon-world','--example','world_probe'],'compile-rust')
    metadata=json.loads(subprocess.check_output(['cargo','metadata','--no-deps','--format-version','1'],cwd=lab.ROOT,text=True))
    binary=Path(metadata['target_directory'])/'fast/examples'/('world_probe.exe' if os.name=='nt' else 'world_probe')
    run([binary,'world_ray_fixture',build],'rust');references=[]
    for side,jar in jars.items():
        java(side,side,build);reference=build/f'{side}.txt';matched=base.compare(reference,build/'rust.txt')
        pick=(build/f'{side}-pick.txt').read_text().splitlines()
        for package,case,key,expected in [
            ('horizon-client-lib','fluid_clip_matrix_matches_vanilla_modes_shapes_and_ties','HORIZON_FLUID_HITS',','.join(pick[1:])),
            ('horizon-client','a_pick_ray_ends_a_distance_along_the_look','HORIZON_PICK_VECTOR',pick[0]),
        ]:
            with (build/f'{side}-{case}.log').open('w') as log:
                subprocess.run(['cargo','test','-p',package,'--lib',case],cwd=lab.ROOT,check=True,
                               env={**os.environ,key:expected},stdout=log,stderr=subprocess.STDOUT)
        # `Game::bucket_hit`, the block and face an empty bucket's use picks, against the actual clip.
        bucket_log = build / f'{side}-bucket.log'
        resources = os.environ.get('HORIZON_TEST_RESOURCES') or str(lab.RESOURCES)
        with bucket_log.open('w') as log:
            result = subprocess.run(
                ['cargo', 'test', '-p', 'horizon-client', '--lib', 'bucket_rays_match_vanilla'],
                cwd=lab.ROOT, stdout=log, stderr=subprocess.STDOUT,
                env={**os.environ, 'HORIZON_TEST_RESOURCES': resources,
                     'HORIZON_BUCKET_RAYS': f'{bucket_inputs},{build/f"{side}-bucket.txt"}'})
        output = bucket_log.read_text(encoding='utf-8', errors='replace')
        marker = 'bucket_rays_match_vanilla ... ok'
        if result.returncode or marker not in output:
            # Keep the Rust failure in the short tail that hosted parity prints.
            reason = f'cargo exited {result.returncode}' if result.returncode else 'the bucket ray test did not run'
            raise SystemExit(f'{side}: {reason}\n{output}')
        # Hosted parity only uploads the harness logs on failure.
        if summary := os.environ.get('GITHUB_STEP_SUMMARY'):
            with open(summary, 'a', encoding='utf-8') as stream:
                print(f'- world_ray ({side}): `{marker}`', file=stream)
        references.append({'side':side,'jar_sha256':lab.digest(jar,'sha256'),'output_sha256':lab.digest(reference,'sha256'),'matched_output_lines':matched})
        print(f'{side}: {matched:,} world-ray output lines match Rust',flush=True)
    base.ensure_sources_unchanged(sources,tested_sources);base.ensure_sources_unchanged(fixture_paths,tested_fixtures)
    report={'schema':1,'minecraft':lock['minecraft']['version'],'manifest_sha1':lock['minecraft']['manifest_sha1'],'platform':platform.platform(),'java':subprocess.check_output(['java','--version'],text=True).splitlines()[0],'rustc':subprocess.check_output(['rustc','--version'],text=True).strip(),'fixtures':len(fixtures),'sources_sha256':tested_sources,'fixtures_sha256':tested_fixtures,'rust_output_sha256':lab.digest(build/'rust.txt','sha256'),'references':references,'scope':'Actual BlockGetter.clip, clipWithInteractionOverride and native ClipContext block/fluid selection. Covers collision/outline/visual clip modes, none/source/any/water fluid modes, nearest-hit ties, face-only interaction overrides, inside hits, misses, zero/signed-zero/tiny rays, ordered block/fluid reads and provider failures. Fall-reset mode (removed as a clip mode in 26.4) runs the actual ServerPlayer.fallDamageResettingHack over controlled providers: block tag, end portals/gateways, nether-portal delay with lazy rule queries, entity-inside shapes and swept fluid boxes. Registered outline/visual/interaction shapes, live world binding and gameplay integration remain separate work, except the block and face an empty bucket picks (Game::bucket_hit), compared over real waterlogged, dry and fluid blocks in both orders of the first fluid shape query. Nonfinite rays and exhausted visit budgets return explicit Rust errors rather than fabricated misses.'}
    lab.write_json(report_path,report);print(f'Scoped world ray parity passed: {report_path}')


if __name__=='__main__':main()
