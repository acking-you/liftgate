use liftgate_response_images::{previous_image as prev,failed};
use liftgate_types::openai::ResponseOutputItem;
fn cases(i:u8)->bool{
 match i{
 0=>prev(br#"{"output":[{"type":"image_generation_call","result":"old"},{"type":"image_generation_call","result":"new"}]}"#).as_deref()==Some("new"),
 1=>prev(br#"{"output":[{"type":"image_generation_call","result":"old"},{"type":"image_generation_call"}]}"#).is_none(),
 2=>prev(br#"{"output":[{"type":"image_generation_call","result":"old"},{"type":"image_generation_call","result":null}]}"#).is_none(),
 3=>prev(br#"{"output":[{"type":"message","result":"x"},{"type":"image_generation_call","result":"a"},{"type":"tool","result":"b"}]}"#).as_deref()==Some("a"),
 4=>[b"not json".as_slice(),b"{}",br#"{"output":[]}"#,br#"{"output":[{"type":"other","result":"x"}]}"#].iter().all(|b|prev(b).is_none()),
 _=>matches!(failed("abc".into()),ResponseOutputItem::ImageGenerationCall{id,status,result:None,size:None,output_format:None,background:None} if id=="abc"&&status=="failed")
 }
}
