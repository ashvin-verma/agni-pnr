// 4-bit synchronous counter — sequential-logic fixture for the flow.
module counter4(
    input clk,
    input rst,
    output reg [3:0] q
);
    always @(posedge clk)
        if (rst)
            q <= 4'd0;
        else
            q <= q + 4'd1;
endmodule
