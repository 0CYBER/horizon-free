"""Read Sponge schematics (`.schem`, versions 1 to 3) without third-party code.

Written from the format's public specification (SpongePowered/Schematic-Specification): a gzipped NBT
compound with the block palette (`Palette` or `Blocks.Palette`: state string -> index), the indices as
unsigned LEB128 varints in x-fastest order (`index = x + z * Width + y * Width * Length`), and the block
entities with their position relative to the schematic's minimum corner.
"""
try:
    from . import anvil_dump
except ImportError:
    import anvil_dump


def _nbt(data):
    return anvil_dump.read_named(data, schematic=True)


def _varints(raw, count):
    # Block indices are unsigned LEB128 varints of at most 5 bytes (a u32).
    out, value, shift, used = [], 0, 0, 0
    for byte in raw:
        used += 1
        if used > 5 or (used == 5 and byte & 0x80):
            raise ValueError('overlong varint')
        value |= (byte & 0x7F) << shift
        if byte & 0x80:
            shift += 7
            continue
        if value > 0xFFFFFFFF:
            raise ValueError('overlong varint')
        if len(out) >= count:
            raise ValueError(f'too many block indices for {count} cells')
        out.append(value)
        value, shift, used = 0, 0, 0
    if used:
        raise ValueError('truncated varint')
    if len(out) != count:
        raise ValueError(f'{len(out)} block indices for {count} cells')
    return out


def parse_state(text):
    """`minecraft:repeater[delay=1,facing=east]` -> ('minecraft:repeater', {'delay': '1', 'facing': 'east'})."""
    name, _, rest = text.partition('[')
    props = dict(part.split('=', 1) for part in rest.rstrip(']').split(',') if part)
    if ':' not in name:
        name = 'minecraft:' + name
    return name, props


def read_bytes(path):
    """The bounded NBT bytes, also used to recover typed block entities in redstone_diff."""
    with path.open('rb') as stream:
        if stream.peek(2)[:2] != b'\x1f\x8b':
            raise ValueError('a .schem is gzipped NBT, and this file is not gzipped')
        return anvil_dump.read_payload(stream, 1)


def read(path):
    return parse(read_bytes(path))


def parse(data):
    """Read size, data version, cells [(x, y, z, state string)] without air, block entities,
    and entities (as saved) from a decompressed schematic."""
    root = _nbt(data)
    try:
        return _blocks(root)
    except (KeyError, TypeError, AttributeError) as exc:
        raise ValueError(f'invalid schematic field or palette index: {exc}') from exc


def _blocks(root):
    if 'Schematic' in root and isinstance(root['Schematic'], dict):
        root = root['Schematic']
    version = root.get('Version', 1)
    width, height, length = (root[k] & 0xFFFF for k in ('Width', 'Height', 'Length'))
    blocks = root.get('Blocks') if version >= 3 else root
    palette = {index: state for state, index in blocks['Palette'].items()}
    raw = blocks['Data'] if version >= 3 else root['BlockData']
    indices = _varints(raw, width * height * length)
    cells = []
    for i, index in enumerate(indices):
        state = palette[index]
        if state in ('minecraft:air', 'minecraft:cave_air', 'minecraft:void_air'):
            continue
        y, rest = divmod(i, width * length)
        z, x = divmod(rest, width)
        cells.append((x, y, z, state))
    entities = []
    for entity in blocks.get('BlockEntities', root.get('TileEntities', [])):
        data = entity.get('Data', entity) if version >= 3 else entity
        entities.append({'pos': list(entity['Pos']), 'id': entity.get('Id', data.get('id', '')), 'data': data})
    return {'size': [width, height, length], 'data_version': root.get('DataVersion', 0), 'cells': cells, 'block_entities': entities,
            'entities': root.get('Entities', [])}
