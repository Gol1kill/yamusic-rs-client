type Rgb = [u8; 3];
type Bucket = (&'static str, u16, u16, Rgb, [Rgb; 16]);

const fn bucket(name: &'static str, start: u16, end: u16, color: Rgb) -> Bucket {
    let mut stops = [[0; 3]; 16];
    let mut index = 0;
    while index < stops.len() {
        let weight = (15 - index) as u16;
        let mut channel = 0;
        while channel < 3 {
            stops[index][channel] = ((color[channel] as u16 * weight * weight + 112) / 225) as u8;
            channel += 1;
        }
        index += 1;
    }
    (name, start, end, color, stops)
}

pub const BUCKETS: [Bucket; 12] = [
    bucket("cherry", 345, 14, [216, 80, 107]),
    bucket("peach", 15, 44, [227, 119, 73]),
    bucket("honey", 45, 74, [202, 158, 65]),
    bucket("lime", 75, 104, [141, 171, 75]),
    bucket("fern", 105, 134, [93, 166, 100]),
    bucket("jade", 135, 164, [66, 166, 130]),
    bucket("lagoon", 165, 194, [62, 161, 168]),
    bucket("slate", 195, 224, [89, 134, 188]),
    bucket("iris", 225, 254, [103, 113, 207]),
    bucket("violet", 255, 284, [150, 103, 195]),
    bucket("orchid", 285, 314, [184, 96, 182]),
    bucket("rose", 315, 344, [206, 93, 140]),
];

pub const LIGHTNESS: [(&str, u8, u8); 3] = [
    ("iris", 0, 30),
    ("slate", 30, 65),
    ("lagoon", 65, 100),
];
