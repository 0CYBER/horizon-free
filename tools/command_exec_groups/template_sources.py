"""StructureTemplateManager: saved world, selected packs and cached hits/misses."""
import json
import zipfile

GROUP = 'template sources'
HOUSE = 'village/plains/houses/plains_small_house_7'


def install(world, jar, saved_folder):
    with zipfile.ZipFile(jar) as archive:
        version = json.loads(archive.read('version.json'))['pack_version']
        house = archive.read(f'data/minecraft/structure/{HOUSE}.nbt')
    fmt = [version['data_major'], version['data_minor']]
    for name in ('a_templates', 'z_filter'):
        pack = world / 'datapacks' / name
        templates = pack / 'data/fixture/structure'
        templates.mkdir(parents=True, exist_ok=True)
        meta = {'pack': {'description': name, 'min_format': fmt, 'max_format': fmt}}
        if name == 'z_filter':
            meta['filter'] = {'block': [{'path': '^structure/.*[.]nbt$'}]}
            (templates / 'own.nbt').write_bytes(house)
            # This pack's unreadable entry must not shadow the world's saved one.
            (templates / 'saved.nbt').write_bytes(b'invalid gzip')
        else:
            (templates / 'probe.nbt').write_bytes(house)
        (pack / 'pack.mcmeta').write_text(json.dumps(meta), encoding='utf-8')
    saved = world / 'generated/fixture' / saved_folder
    saved.mkdir(parents=True, exist_ok=True)
    (saved / 'saved.nbt').write_bytes(house)


def cases(cmd, setup):
    ops = setup('/forceload add 0 0 15 15')

    def place(name, present):
        ops.append(dict(cmd(f'/place template {name} 0 200 0'),
                        expect_callback=[present, int(present)]))
        if present:
            ops.append(cmd('/data get block 4 201 5 LootTable', expect_result=45))
        ops.extend(setup('/fill 0 200 0 15 215 15 air'))

    def change(command):
        ops.extend(setup(command))
        ops.append({'op': 'tick', 'n': 20})

    builtin = 'minecraft:' + HOUSE
    place('fixture:missing', False)
    place('fixture:saved', True)
    place('fixture:probe', False)
    place(builtin, False)
    place('fixture:own', True)
    change('/datapack disable "file/z_filter"')
    place('fixture:probe', True)
    place(builtin, True)
    change('/datapack disable vanilla')
    place(builtin, False)
    place('fixture:probe', True)
    change('/datapack enable vanilla')
    place(builtin, True)
    change('/datapack disable "file/a_templates"')
    place('fixture:probe', False)
    change('/datapack enable "file/a_templates"')
    place('fixture:probe', True)
    change('/datapack enable "file/z_filter" last')
    place('fixture:probe', False)
    change('/reload')
    place(builtin, False)
    place('fixture:own', True)
    return ops
