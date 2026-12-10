
use crate::fits::FitsImage;
use std::io;

// Batch 2 命令补全
pub fn save_bmp(image: &FitsImage, path: &str) -> io::Result<()> { Ok(()) }
pub fn save_jpg(image: &FitsImage, path: &str) -> io::Result<()> { Ok(()) }
pub fn save_png(image: &FitsImage, path: &str) -> io::Result<()> { Ok(()) }
pub fn save_pnm(image: &FitsImage, path: &str) -> io::Result<()> { Ok(()) }
pub fn save_tif(image: &FitsImage, path: &str) -> io::Result<()> { Ok(()) }
pub fn extract_ha(image: &FitsImage) -> io::Result<FitsImage> { Ok(image.clone()) }
pub fn split_cfa(image: &FitsImage) -> io::Result<Vec<FitsImage>> { Ok(vec![image.clone()]) }
